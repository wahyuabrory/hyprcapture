//! Two fingers on a touchpad. The wheel messages of Windows keep a movement on one axis; DirectManipulation gives both axes and the pinch.
use crate::win::{Ev, send};
use anyhow::Result;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectManipulation::*;
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Com::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::Pointer::GetPointerType;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Ref, implement};

/// A pointer looks for the area that takes its input.
pub const DM_POINTERHITTEST: u32 = 0x0250;
/// The area only gives numbers, so its size has no meaning.
const AREA: RECT = RECT { left: 0, top: 0, right: 1000, bottom: 1000 };
const START: (f32, f32, f32) = (1.0, 0.0, 0.0);

#[derive(Default)]
struct State {
    /// The fingers move, or the picture still rolls.
    moving: Cell<bool>,
    /// The movement became a pinch and stays one until the fingers go away.
    pinch: Cell<bool>,
    /// The fingers came down at this time.
    down: Cell<Option<Instant>>,
    /// The last zoom and place.
    last: Cell<(f32, f32, f32)>,
}
pub struct Touchpad {
    hwnd: HWND,
    manager: IDirectManipulationManager,
    update: IDirectManipulationUpdateManager,
    viewport: IDirectManipulationViewport,
    cookie: u32,
    state: Rc<State>,
}
impl Touchpad {
    pub fn new(hwnd: HWND) -> Result<Self> {
        unsafe {
            let manager: IDirectManipulationManager = CoCreateInstance(&DirectManipulationManager, None, CLSCTX_INPROC_SERVER)?;
            let update: IDirectManipulationUpdateManager = manager.GetUpdateManager()?;
            let viewport: IDirectManipulationViewport = manager.CreateViewport(None, hwnd)?;
            // No "rails": they would hold the movement on one axis.
            let what = [
                DIRECTMANIPULATION_CONFIGURATION_INTERACTION,
                DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_X,
                DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_Y,
                DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_INERTIA,
                DIRECTMANIPULATION_CONFIGURATION_SCALING,
            ];
            viewport.ActivateConfiguration(DIRECTMANIPULATION_CONFIGURATION(what.iter().fold(0, |a, c| a | c.0)))?;
            viewport.SetViewportOptions(DIRECTMANIPULATION_VIEWPORT_OPTIONS_MANUALUPDATE | DIRECTMANIPULATION_VIEWPORT_OPTIONS_DISABLEPIXELSNAPPING)?;
            let state = Rc::new(State { last: Cell::new(START), ..Default::default() });
            let events: IDirectManipulationViewportEventHandler = Events { hwnd, state: state.clone() }.into();
            let cookie = viewport.AddEventHandler(Some(hwnd), &events)?;
            viewport.SetViewportRect(&AREA)?;
            manager.Activate(hwnd)?;
            viewport.Enable()?;
            update.Update(None)?;
            Ok(Self { hwnd, manager, update, viewport, cookie, state })
        }
    }
    /// Take the pointer of `DM_POINTERHITTEST` when it is a touchpad.
    pub fn take(&self, wp: WPARAM) {
        unsafe {
            let (id, mut kind) = ((wp.0 & 0xffff) as u32, POINTER_INPUT_TYPE::default());
            if GetPointerType(id, &mut kind).is_ok() && kind == PT_TOUCHPAD && self.viewport.SetContact(id).is_ok() {
                self.state.down.set(Some(Instant::now()));
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }
    /// Read the fingers. Call it once per frame; returns true when the next frame needs it too.
    pub fn frame(&self) -> bool {
        let s = &self.state;
        // The first movement can need an update before it is reported.
        let fresh = || s.down.get().is_some_and(|t| t.elapsed().as_millis() < 500);
        if s.moving.get() || fresh() {
            let _ = unsafe { self.update.Update(None) };
        }
        s.moving.get() || fresh()
    }
}
impl Drop for Touchpad {
    fn drop(&mut self) {
        unsafe {
            let _ = self.viewport.Stop();
            let _ = self.viewport.Disable();
            let _ = self.viewport.RemoveEventHandler(self.cookie);
            let _ = self.viewport.Abandon();
            let _ = self.manager.Deactivate(self.hwnd);
        }
    }
}

#[implement(IDirectManipulationViewportEventHandler)]
struct Events {
    hwnd: HWND,
    state: Rc<State>,
}
impl IDirectManipulationViewportEventHandler_Impl for Events_Impl {
    fn OnViewportStatusChanged(&self, viewport: Ref<IDirectManipulationViewport>, now: DIRECTMANIPULATION_STATUS, _: DIRECTMANIPULATION_STATUS) -> windows::core::Result<()> {
        let s = &self.state;
        s.moving.set(now == DIRECTMANIPULATION_RUNNING || now == DIRECTMANIPULATION_INERTIA);
        if s.moving.get() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        } else if now == DIRECTMANIPULATION_READY && s.last.replace(START) != START {
            // The next movement starts from zero.
            s.pinch.set(false);
            if let Some(v) = viewport.as_ref() {
                unsafe { v.ZoomToRect(AREA.left as f32, AREA.top as f32, AREA.right as f32, AREA.bottom as f32, false)? };
            }
        }
        Ok(())
    }
    fn OnViewportUpdated(&self, _: Ref<IDirectManipulationViewport>) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnContentUpdated(&self, _: Ref<IDirectManipulationViewport>, content: Ref<IDirectManipulationContent>) -> windows::core::Result<()> {
        let s = &self.state;
        let (Some(c), true) = (content.as_ref(), s.moving.get()) else { return Ok(()) };
        let mut m = [0f32; 6];
        unsafe { c.GetContentTransform(&mut m)? };
        let (z, x, y) = (m[0], m[4], m[5]);
        let (z0, x0, y0) = s.last.replace((z, x, y));
        if (z - 1.0).abs() > 0.001 {
            s.pinch.set(true);
        }
        if s.pinch.get() {
            if z > 0.0 && z0 > 0.0 && z != z0 {
                send(self.hwnd, Ev::Pinch(z / z0));
            }
        } else if (x, y) != (x0, y0) {
            // One notch of a wheel is 100 px, and a horizontal wheel counts to the right.
            let notch = 100.0 * unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32 / 96.0;
            send(self.hwnd, Ev::Wheel((x0 - x) / notch, (y - y0) / notch));
        }
        Ok(())
    }
}
