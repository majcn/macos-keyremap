//! Minimal macOS key/mouse remapper built on a CGEventTap.
//! Edit shortcuts in `keymap.toml`; the engine below rarely needs changes.

mod config;
mod macos;

use std::os::raw::c_void;
use std::ptr;
use std::sync::atomic::AtomicPtr;
use std::sync::atomic::Ordering;

use core_foundation::base::TCFType;
use core_foundation::runloop::CFRunLoop;
use core_graphics::event::CGEventTap;
use core_graphics::event::CGEventTapLocation;
use core_graphics::event::CGEventTapOptions;
use core_graphics::event::CGEventTapPlacement;
use core_graphics::event::CGEventType;
use core_graphics::event::CallbackResult;
use core_graphics::event::EventField;

// The callback can't reach the tap to re-enable it, so we stash its mach port
// here and re-arm via the one C call the crate doesn't wrap.
static TAP_PORT: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

unsafe extern "C" {
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
}

fn main() {
    // Levels via RUST_LOG (error|warn|info|debug|trace); defaults to warn.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    print!("{}", config::SUMMARY);

    let tap = CGEventTap::new(
        CGEventTapLocation::Session,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::Default,
        vec![CGEventType::KeyDown, CGEventType::FlagsChanged],
        |_proxy, etype, event| {
            match etype {
                // macOS disables the tap after sleep/wake or load spikes — re-enable
                // it, or keyremap goes silently deaf (launchd won't help; not a crash).
                CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
                    log::warn!("event tap disabled — re-enabling");
                    let port = TAP_PORT.load(Ordering::Relaxed);
                    if !port.is_null() {
                        // SAFETY: `port` is the live tap's mach port, set once at startup.
                        unsafe { CGEventTapEnable(port, true) };
                    }
                }
                // Skip our own synthesized keystrokes so the tap doesn't reprocess them.
                _ if macos::is_synthetic(event) => {}
                CGEventType::KeyDown => {
                    let kc = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as macos::Key;
                    let fl = event.get_flags().bits();
                    log::trace!("keyDown   keycode={kc} flags={fl:#010x}");
                    if config::on_key_down(kc, fl) {
                        return CallbackResult::Drop; // swallow the original
                    }
                }
                CGEventType::FlagsChanged => {
                    let fl = event.get_flags().bits();
                    log::trace!(
                        "flagsChg  flags={fl:#010x}  fn={} ctrl={} cmd={} opt={} shift={}",
                        fl & macos::flag::FN != 0,
                        fl & macos::flag::CTRL != 0,
                        fl & macos::flag::CMD != 0,
                        fl & macos::flag::OPT != 0,
                        fl & macos::flag::SHIFT != 0,
                    );
                    config::on_flags_changed(fl);
                }
                _ => {}
            }

            CallbackResult::Keep
        },
    )
    .expect(
        "failed to create event tap — grant Accessibility (System Settings → \
         Privacy & Security → Accessibility) to this binary or its launcher, then rerun",
    );

    TAP_PORT.store(tap.mach_port().as_concrete_TypeRef() as *mut c_void, Ordering::Relaxed);

    let source = tap.mach_port().create_runloop_source(0).expect("failed to create run loop source");
    // SAFETY: reads the `kCFRunLoopCommonModes` extern static.
    CFRunLoop::get_current().add_source(&source, unsafe { core_foundation::runloop::kCFRunLoopCommonModes });
    tap.enable();

    log::info!("keyremap running");
    CFRunLoop::run_current();
}
