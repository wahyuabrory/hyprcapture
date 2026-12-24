//! Rune scripting. `init.rn` in the settings folder adds hotkeys and reacts to captures.
use crate::config::*;
use crate::win::Remote;
use anyhow::{Context as _, Result, anyhow};
use rune::runtime::{Function, Object, budget};
use rune::termcolor::Buffer;
use rune::{Context, Diagnostics, Module, Source, Sources, Unit, Value, Vm};
use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

const EXAMPLE: &str = r#"// HyprCapture script, written in Rune (https://rune-rs.github.io).
// Select "Reload" in the tray menu after a change.
//
// Functions:
//   bind(keys, function)        add a global hotkey, for example "Ctrl+Shift+4"
//   open(mode) edit(mode) quick(mode) record(mode)
//                               mode: "region", "window", "fullscreen", or "" for the default
//   record_toggle() record_stop() cancel()
//   run(command)                any hcap command, for example "quick window --no-save"
//   exec(program, [arguments])  start a program without a window
//   copy(text) toast(title, text) log(text)

pub fn main() {
    // bind("Ctrl+Shift+4", || edit("region"));
    // bind("Ctrl+Shift+5", || run("quick window --no-save"));
}

// Runs after each saved capture. shot has path, mode, app and title.
pub fn after_capture(shot) {
    // if shot.mode == "window" {
    //     toast("Saved", shot.path);
    // }
}
"#;
/// Enough for real scripts; it ends an endless loop.
const STEPS: usize = 20_000_000;

type Program = (Arc<rune::runtime::RuntimeContext>, Arc<Unit>);
thread_local!(static PROGRAM: RefCell<Option<Program>> = const { RefCell::new(None) });

/// The script path. The file is made on the first call.
pub fn ensure() -> PathBuf {
    let p = dir().join("init.rn");
    if !p.exists() {
        if let Err(e) = std::fs::create_dir_all(dir()).and_then(|_| std::fs::write(&p, EXAMPLE)) {
            crate::log(&format!("init.rn: {e}"));
        }
    }
    p
}
fn say(what: &str, e: impl std::fmt::Display) {
    crate::log(&format!("init.rn, {what}: {e}"));
    crate::output::toast("init.rn", &format!("{what}: {e}"), None);
}
fn module() -> Result<Module> {
    let mut m = Module::new();
    m.function("bind", |keys: String, f: Function| {
        let name = keys.clone();
        let run = move || {
            if let Err(e) = budget::with(STEPS, || f.call::<Value>(()).into_result()).call() {
                say(&name, e);
            }
        };
        if let Err(e) = crate::bind(&keys, Rc::new(run)) {
            say("bind", e);
        }
    })
    .build()?;
    macro_rules! mode {
        ($($n:literal),*) => { $(m.function($n, |mode: String| crate::run_line(&format!("{} {mode}", $n))).build()?;)* };
    }
    mode!("open", "edit", "quick", "record");
    m.function("record_toggle", || crate::run_line("record-toggle")).build()?;
    m.function("record_stop", || crate::run_line("record-stop")).build()?;
    m.function("cancel", || crate::run_line("cancel")).build()?;
    m.function("run", |c: String| crate::run_line(&c)).build()?;
    m.function("log", |s: String| crate::log(&s)).build()?;
    m.function("toast", |a: String, b: String| crate::output::toast(&a, &b, None)).build()?;
    m.function("copy", |s: String| {
        if let Err(e) = crate::clip::set_text(&s) {
            say("copy", e);
        }
    })
    .build()?;
    m.function("exec", |p: String, args: Vec<String>| {
        if let Err(e) = std::process::Command::new(expand(&p)).args(args).creation_flags(crate::ocr::NO_WINDOW).spawn() {
            say(&p, e);
        }
    })
    .build()?;
    Ok(m)
}
/// Compile the script and run `main`.
pub fn load() -> Result<()> {
    PROGRAM.set(None);
    let path = ensure();
    let mut context = Context::with_default_modules()?;
    context.install(module()?)?;
    let runtime = Arc::new(context.runtime()?);
    let mut sources = Sources::new();
    sources.insert(Source::from_path(&path).with_context(|| format!("Cannot read {}", path.display()))?)?;
    let mut notes = Diagnostics::new();
    let unit = rune::prepare(&mut sources).with_context(&context).with_diagnostics(&mut notes).build();
    if !notes.is_empty() {
        let mut b = Buffer::no_color();
        notes.emit(&mut b, &sources)?;
        crate::log(&format!("init.rn\n{}", String::from_utf8_lossy(b.as_slice())));
    }
    let unit = Arc::new(unit.map_err(|_| anyhow!("init.rn has an error. The log file has the details."))?);
    PROGRAM.set(Some((runtime, unit)));
    call("main", ())
}
fn call(name: &str, args: impl rune::runtime::GuardedArgs) -> Result<()> {
    let Some((r, u)) = PROGRAM.with_borrow(|p| p.clone()) else { return Ok(()) };
    let mut vm = Vm::new(r, u);
    if vm.lookup_function([name]).is_err() {
        return Ok(());
    }
    budget::with(STEPS, || vm.call([name], args)).call().map_err(|e| anyhow!("init.rn, {name}: {e}"))?;
    Ok(())
}
/// Tell the script about a finished file. Any thread can call this.
pub fn after(ui: Remote, path: &Option<PathBuf>, mode: Mode, meta: &Meta) {
    let Some(p) = path else { return };
    let v = [("path", p.to_string_lossy().to_string()), ("mode", mode.key().into()), ("app", meta.class.clone()), ("title", meta.title.clone())];
    ui.run(move || {
        let r = (|| {
            let mut o = Object::new();
            for (k, v) in v {
                o.insert(rune::alloc::String::try_from(k)?, rune::to_value(v)?)?;
            }
            call("after_capture", (o,))
        })();
        if let Err(e) = r {
            say("after_capture", e);
        }
    });
}
