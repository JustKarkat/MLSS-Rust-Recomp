//! Runs the recompiled guest on its own thread.
//!
//! Recompiled code lives on the *host call stack* (BL = C call), so it cannot be
//! suspended when the game calls VBlankIntrWait/Halt. Instead the runtime calls
//! `g_runtime_frame_hook` from inside that SWI; the hook advances the hardware,
//! renders the PPU into `gba.fb`, hands the frame to the UI thread and blocks
//! until the UI has presented it. The UI thread therefore keeps pumping window
//! events while the guest keeps its deep call stack.
//!
//! Ownership protocol: `gba` is only touched by the guest thread while it is
//! running, and only by the UI thread while the guest is parked in the hook
//! (between `wait_frame()` returning true and `resume()`).

use mlss_gba::Gba;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::Duration;

struct GuestSide {
    frame_tx: SyncSender<()>,
    resume_rx: Receiver<()>,
    gba: *mut Gba,
}

// Only ever touched from the guest thread after `spawn`.
static mut GUEST_SIDE: Option<GuestSide> = None;

/// Advance hardware one frame, render it, hand it to the UI, wait for resume.
extern "C" fn frame_hook() {
    unsafe {
        let side = (*std::ptr::addr_of!(GUEST_SIDE))
            .as_ref()
            .expect("frame_hook called before Guest::spawn");
        let gba = &mut *side.gba;
        gba.sync(mlss_gba::CYCLES_PER_FRAME);
        gba.fb.0.fill(0);
        mlss_ppu::render_frame(&gba.io.b, &gba.pal, &gba.vram, &gba.oam, &mut gba.fb.0);
        gba.frame_ready = true;
        if side.frame_tx.send(()).is_ok() {
            let _ = side.resume_rx.recv();
        } else {
            // UI side is gone (window closed): park forever, process is exiting.
            loop {
                std::thread::park();
            }
        }
    }
}

pub struct Guest {
    frame_rx: Receiver<()>,
    resume_tx: SyncSender<()>,
}

impl Guest {
    /// Start the guest. `gba` must stay valid (not move) for the process lifetime
    /// and CPU/runtime state must already be initialised.
    pub fn spawn(gba: *mut Gba) -> Guest {
        let (frame_tx, frame_rx) = sync_channel(0);
        let (resume_tx, resume_rx) = sync_channel(0);
        unsafe {
            GUEST_SIDE = Some(GuestSide { frame_tx, resume_rx, gba });
            mlss_recomp_rt::g_runtime_frame_hook = Some(frame_hook);
        }
        std::thread::Builder::new()
            .name("mlss-guest".into())
            // Recompiled BL chains use the host stack; give them plenty.
            .stack_size(512 << 20)
            .spawn(|| loop {
                // Returns only when the interpreter is stuck or at a frame
                // boundary PC; still present a frame so the UI stays alive.
                mlss_recomp_rt::dispatch_loop();
                frame_hook();
            })
            .expect("spawn guest thread");
        Guest { frame_rx, resume_tx }
    }

    /// Wait (bounded) for the guest to finish a frame. `true` = frame ready and
    /// the guest is parked: read `gba.fb`, then call [`resume`](Self::resume).
    pub fn wait_frame(&self) -> bool {
        match self.frame_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(()) => true,
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => false,
        }
    }

    pub fn resume(&self) {
        let _ = self.resume_tx.send(());
    }
}
