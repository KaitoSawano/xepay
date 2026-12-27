// Copyright (c) 2026 Aldianokto
// Distributed under the Apache License, see the accompanying
// file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

//! Names the code that was running when the process hit a stack overflow or another fatal memory
//! fault (SIGSEGV / SIGBUS). Linux only.
//!
//! Why: the node has aborted with "thread 'rpc-conn' has overflowed its stack" while only a few
//! KiB of a 256 MiB stack were in use a moment before. The default message does not say which
//! function recursed. This handler writes the first frames of the faulting stack to `debug.log`
//! and to the screen, as raw addresses plus the memory map of the executable.
//! `scripts/src/symbolize-crash.py` turns them into function names. Nothing here changes behaviour:
//! after the report the default action runs, and the process dies exactly as it did before.
//!
//! The handler runs on the alternate stack that Rust gives every thread. It collects at most
//! `MAX_FRAMES` frames, so a runaway recursion of millions of frames is cheap to report.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use nix::sys::signal::{sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal};

/// How many frames of the faulting stack are written down.
pub const MAX_FRAMES: usize = 48;

struct Frames {
    ips: [usize; MAX_FRAMES],
    n: usize,
}

extern "C" {
    fn _Unwind_Backtrace(
        trace: extern "C" fn(*mut c_void, *mut c_void) -> i32,
        arg: *mut c_void,
    ) -> i32;
    #[cfg(not(target_arch = "arm"))]
    fn _Unwind_GetIP(ctx: *mut c_void) -> usize;
    #[cfg(target_arch = "arm")]
    fn _Unwind_VRS_Get(
        ctx: *mut c_void,
        class: i32,
        regno: u32,
        representation: i32,
        value: *mut c_void,
    ) -> i32;
}

/// The instruction pointer of an unwinder frame.
///
/// On 32-bit ARM (the EHABI unwinder) `_Unwind_GetIP` is a C macro, not a function, so linking to
/// it fails. The macro reads core register 15 (the program counter) through `_Unwind_VRS_Get`
/// and clears the Thumb bit; the same is done here.
///
/// # Safety
/// `ctx` must be the context the unwinder passed to its callback.
#[cfg(not(target_arch = "arm"))]
unsafe fn frame_ip(ctx: *mut c_void) -> usize {
    _Unwind_GetIP(ctx)
}

/// See the other `frame_ip`.
///
/// # Safety
/// `ctx` must be the context the unwinder passed to its callback.
#[cfg(target_arch = "arm")]
unsafe fn frame_ip(ctx: *mut c_void) -> usize {
    const UVRSC_CORE: i32 = 0; // _UVRSC_CORE
    const UVRSD_UINT32: i32 = 0; // _UVRSD_UINT32
    const PC: u32 = 15;
    let mut value: u32 = 0;
    _Unwind_VRS_Get(
        ctx,
        UVRSC_CORE,
        PC,
        UVRSD_UINT32,
        &mut value as *mut u32 as *mut c_void,
    );
    (value & !1) as usize
}

/// Called by the unwinder for every frame. Returning 5 (`_URC_END_OF_STACK`) stops the walk.
extern "C" fn collect(ctx: *mut c_void, arg: *mut c_void) -> i32 {
    // SAFETY: `arg` is the `Frames` that `on_fault` passed in, alive for the whole walk.
    let frames = unsafe { &mut *(arg as *mut Frames) };
    if frames.n >= MAX_FRAMES {
        return 5;
    }
    // SAFETY: `ctx` is the context the unwinder hands to its callback.
    frames.ips[frames.n] = unsafe { frame_ip(ctx) };
    frames.n += 1;
    0
}

/// The text of the report. Pure, so that it can be tested.
pub fn format_report(
    signal: i32,
    address: usize,
    thread: &str,
    ips: &[usize],
    maps: &[String],
) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    };
    let mut text = format!(
        "FAULT signal={} address=0x{:x} thread={} frames={}",
        signal,
        address,
        clean(thread),
        ips.len()
    );
    for ip in ips {
        text.push_str(&format!(" 0x{:x}", ip));
    }
    for line in maps {
        text.push_str(&format!("\nFAULT-MAP {}", clean(line)));
    }
    text
}

/// The lines of /proc/self/maps that belong to the running executable.
fn exe_maps() -> Vec<String> {
    let exe = match std::env::current_exe() {
        Ok(p) => p.to_string_lossy().to_string(),
        Err(_) => return Vec::new(),
    };
    match std::fs::read_to_string("/proc/self/maps") {
        Ok(all) => all
            .lines()
            .filter(|l| l.ends_with(exe.as_str()))
            .map(|l| l.to_string())
            .collect(),
        Err(_) => Vec::new(),
    }
}

static REPORTING: AtomicBool = AtomicBool::new(false);

extern "C" fn on_fault(sig: i32, info: *mut nix::libc::siginfo_t, _ctx: *mut c_void) {
    // Only the first fault of the process is reported (a second one while reporting just dies).
    if !REPORTING.swap(true, Ordering::SeqCst) {
        let address = if info.is_null() {
            0
        } else {
            // SAFETY: the kernel passes a valid siginfo_t to a SA_SIGINFO handler.
            unsafe { (*info).si_addr() as usize }
        };
        let mut frames = Frames {
            ips: [0; MAX_FRAMES],
            n: 0,
        };
        // SAFETY: `collect` only reads the frame context and writes into `frames`.
        unsafe {
            _Unwind_Backtrace(collect, &mut frames as *mut Frames as *mut c_void);
        }
        let current = std::thread::current();
        let name = current.name().unwrap_or("unnamed").to_string();
        let text = format_report(sig, address, &name, &frames.ips[..frames.n], &exe_maps());
        eprintln!("{}", text);
        crate::datadir::append_debug_log(&text);
    }
    // Back to the default action: returning re-runs the faulting instruction, which now ends the
    // process the way it ended before this handler existed.
    let default = SigAction::new(SigHandler::SigDfl, SaFlags::empty(), SigSet::empty());
    for s in [Signal::SIGSEGV, Signal::SIGBUS] {
        // SAFETY: restoring the default disposition is always sound.
        let _ = unsafe { sigaction(s, &default) };
    }
}

/// Install the handler for SIGSEGV and SIGBUS. Call once, early in `main`, after the runtime
/// started (it takes over from the message that Rust prints for a stack overflow).
pub fn install() {
    let action = SigAction::new(
        SigHandler::SigAction(on_fault),
        SaFlags::SA_SIGINFO | SaFlags::SA_ONSTACK,
        SigSet::empty(),
    );
    for s in [Signal::SIGSEGV, Signal::SIGBUS] {
        // SAFETY: `on_fault` only uses what is safe enough for a last-gasp report, see the module doc.
        if let Err(e) = unsafe { sigaction(s, &action) } {
            eprintln!(
                "warning: cannot install the fault report for {:?}: {}",
                s, e
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_names_signal_address_thread_and_every_frame() {
        let maps =
            vec!["55d0c0a00000-55d0c0b00000 r-xp 00000000 08:01 7 /root/xepay/xepayd".to_string()];
        let text = format_report(11, 0x7f00_dead_b000, "rpc-conn", &[0x10, 0x20, 0x30], &maps);
        assert_eq!(
            text,
            "FAULT signal=11 address=0x7f00deadb000 thread=rpc-conn frames=3 0x10 0x20 0x30\n\
             FAULT-MAP 55d0c0a00000-55d0c0b00000 r-xp 00000000 08:01 7 /root/xepay/xepayd"
        );
    }

    #[test]
    fn control_characters_in_a_thread_name_cannot_forge_a_line() {
        let text = format_report(11, 0, "a\nFAULT x", &[], &[]);
        assert_eq!(
            text,
            "FAULT signal=11 address=0x0 thread=a FAULT x frames=0"
        );
    }

    #[test]
    fn the_collector_stops_at_the_limit() {
        let mut frames = Frames {
            ips: [0; MAX_FRAMES],
            n: MAX_FRAMES,
        };
        let stop = collect(
            std::ptr::null_mut(),
            &mut frames as *mut Frames as *mut c_void,
        );
        assert_eq!(stop, 5);
        assert_eq!(frames.n, MAX_FRAMES);
    }
}
