//! mlss-player — Mario & Luigi: Superstar Saga (USA) native recomp
//!
//! Pure Rust implementation: runtime ABI + translated sprite code + dispatch loop.
//! No emulation — the GBA ROM code is translated to Rust by c2rust and runs
//! directly on this native runtime.

use mlss_recomp_rt::*;
use mlss_recomp_rt::dispatch_lookup;

mod recompiled_000;
mod recompiled_001;
mod recompiled_002;
mod recompiled_003;
mod recompiled_004;
mod recompiled_005;
mod recompiled_006;
mod recompiled_007;
mod guest;
mod renderer;

use std::sync::Arc;
use mlss_gba::{AudioOutput, Gba, FrameSink, FrameBuffer, Input};
use mlss_ppu;
use winit::event_loop::{EventLoop, ActiveEventLoop};
use winit::window::Window;
use winit::event::{Event, ElementState, WindowEvent, KeyEvent};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::application::ApplicationHandler;

struct App {
    gba: Option<Gba>,
    window: Option<Arc<Window>>,
    renderer: Option<renderer::Renderer>,
    instance: wgpu::Instance,
    frame_count: u64,
    guest: Option<guest::Guest>,
    /// APU output stream (cpal). Drains the APU sample buffer on the host
    /// output device; None if no audio device is available.
    audio: Option<AudioOutput>,
    /// Key events queued by the UI thread; applied only while the guest is parked.
    pending_keys: Vec<KeyEvent>,
    /// Set when P is pressed; causes the next rendered frame to be saved as a PNG.
    screenshot_pending: bool,
    /// Auto-screenshot interval in frames (0 = disabled).
    auto_screenshot_frames: u64,
    /// Frames remaining until the next auto-screenshot.
    auto_screenshot_counter: u64,
}

impl App {
    fn new(auto_screenshot_frames: u64) -> Self {
        Self {
            gba: None,
            window: None,
            renderer: None,
            instance: wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::PRIMARY,
                ..Default::default()
            }),
            frame_count: 0,
            guest: None,
            audio: None,
            pending_keys: Vec::new(),
            screenshot_pending: false,
            auto_screenshot_frames,
            auto_screenshot_counter: auto_screenshot_frames,
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            let window = Arc::new(event_loop.create_window(Window::default_attributes()
                .with_title("Mario & Luigi: Superstar Saga — Native Recomp")
                .with_inner_size(winit::dpi::PhysicalSize::new(480, 320))
            ).unwrap());
            // Arc<Window> gives a `Surface<'static>` without any unsafe aliasing.
            let surface = self.instance.create_surface(window.clone()).unwrap();
            self.window = Some(window);
            
            // Create GBA hardware with ROM
            let (rom_path, ..) = parse_args();
            let rom = load_rom(rom_path.as_deref());
            let mut gba = Gba::new(rom);
            gba.boot();

            // Audio: play APU samples on the host output device. Non-fatal if
            // no default output device exists — the game still runs silently.
            let audio = AudioOutput::new(&gba.apu).ok();
            if audio.is_none() {
                eprintln!("[audio] no default output device — running without sound");
            }

            // Initialize CPU state - start at entry point 0x080000C0 (ARM mode)
            unsafe {
                g_cpu.R[15] = 0x080000C0;
                g_cpu.cpsr = 0xD3; // ARM mode, IRQ/FIQ disabled, System mode
            }
            
            // Set GBA hardware for runtime — must take the pointer AFTER moving
            // gba into self.gba so the pointer remains valid.
            self.audio = audio;
            self.gba = Some(gba);
            let gba_ptr = self.gba.as_mut().unwrap() as *mut Gba;
            runtime_set_gba_hardware(gba_ptr);

            // Wire up the RAM-dispatch hook so that native templates can be
            // registered for hot IWRAM/EWRAM code (see register_ram_template).
            // With no templates registered this is a no-op: misses fall through
            // to the interpreter exactly as before.
            unsafe {
                g_runtime_ram_dispatch_hook = Some(ram_dispatch_hook);

                // Register native templates for hot RAM-resident functions.
                // These replace interpreter execution for frequently-missed
                // IWRAM/EWRAM code. Each template ends with runtime_dispatch()
                // to hand control back to the dispatch loop.
                register_ram_template(0x0300_2478, false, ram_template_03002478);
            }
            
            // Initialize renderer with the surface (share App's wgpu Instance so
            // the surface and adapter come from the same instance).
            self.renderer = Some(pollster::block_on(renderer::Renderer::new(&self.instance, surface, 480, 320)).unwrap());

            // Everything the guest needs is initialised: start it on its own thread.
            self.guest = Some(guest::Guest::spawn(gba_ptr));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _window_id: winit::window::WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width, size.height);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                // 'P' saves a screenshot of the current GBA frame.
                if event.physical_key == PhysicalKey::Code(KeyCode::KeyP)
                    && event.state == ElementState::Pressed
                {
                    self.screenshot_pending = true;
                }
                // Never touch `gba` while the guest may be running: queue instead.
                self.pending_keys.push(event);
            }
            WindowEvent::RedrawRequested => {
                // Wait for the guest thread to finish a frame (VBlankIntrWait/Halt),
                // present it, then let the guest continue.
                if let (Some(guest), Some(gba)) = (&self.guest, &mut self.gba) {
                    if guest.wait_frame() {
                        for k in self.pending_keys.drain(..) {
                            update_input(&mut gba.input, &k);
                        }
                        if let Some(renderer) = &mut self.renderer {
                            if let Err(e) = renderer.render(&gba.fb.0, &gba.input) {
                                eprintln!("Render error: {:?}", e);
                            }
                        }
                        self.frame_count += 1;
                        if self.frame_count % 60 == 0 {
                            let mode_bits = unsafe { g_cpu.cpsr & 0x1F };
                            let mode_str = match mode_bits {
                                0x10 => "User",
                                0x11 => "FIQ",
                                0x12 => "IRQ",
                                0x13 => "Supervisor",
                                0x17 => "Abort",
                                0x1B => "Undefined",
                                0x1F => "System",
                                _ => "Unknown",
                            };
                            eprintln!("Frame {}: PC={:08X}, Mode={}", self.frame_count, unsafe { g_cpu.R[15] }, mode_str);
                        }
                        guest.resume();
                    }
                }

                // Screenshot on demand (P): save the frame just rendered.
                if self.screenshot_pending {
                    self.screenshot_pending = false;
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let path = std::path::PathBuf::from(format!("mlss-shot-{ts}.png"));
                    if let Some(renderer) = &mut self.renderer {
                        if let Err(e) = renderer.screenshot(&path) {
                            eprintln!("screenshot {} failed: {e}", path.display());
                        } else {
                            eprintln!("screenshot saved to {}", path.display());
                        }
                    }
                }

                // Auto-screenshot at intervals for testing (only when
                // --auto-screenshot <frames> was passed on the CLI).
                if self.auto_screenshot_frames > 0 {
                    self.auto_screenshot_counter -= 1;
                    if self.auto_screenshot_counter == 0 {
                        self.auto_screenshot_counter = self.auto_screenshot_frames;
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        let path = std::path::PathBuf::from(format!("mlss-auto-{ts}.png"));
                        if let Some(renderer) = &mut self.renderer {
                            if let Err(e) = renderer.screenshot(&path) {
                                eprintln!("auto-screenshot {} failed: {e}", path.display());
                            } else {
                                eprintln!("auto-screenshot saved to {}", path.display());
                            }
                        }
                    }
                }

                // Request next frame
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

/// MLSS (USA) is a 16 MiB cart (0x1000000), not 32 MiB. Accept any plausible GBA
/// image: 1..=32 MiB with the fixed header byte 0x96 at offset 0xB2.
fn rom_looks_valid(rom: &[u8]) -> bool {
    (0x10_0000..=0x200_0000).contains(&rom.len()) && rom.get(0xB2) == Some(&0x96)
}

/// Load ROM from file
fn load_rom(override_path: Option<&str>) -> Vec<u8> {
    // --rom from the launcher takes precedence.
    if let Some(p) = override_path {
        match std::fs::read(p) {
            Ok(rom) => {
                eprintln!("Loaded ROM from {} ({} bytes)", p, rom.len());
                if !rom_looks_valid(&rom) {
                    eprintln!("WARNING: {} does not look like a valid GBA ROM (size/header check failed)", p);
                }
                return rom;
            }
            Err(e) => eprintln!("--rom {}: {e}", p),
        }
    }

    // Try common locations
    let paths = [
        "mlss.gba",
        "Mario & Luigi - Superstar Saga (USA).gba",
        "../mlss.gba",
        "../../mlss.gba",
    ];

    for path in &paths {
        if let Ok(rom) = std::fs::read(path) {
            if rom_looks_valid(&rom) {
                eprintln!("Loaded ROM from {} ({} bytes)", path, rom.len());
                return rom;
            }
            eprintln!("Skipping {}: not a plausible GBA ROM ({} bytes)", path, rom.len());
        }
    }

    // Create empty ROM for testing (will cause crashes but allows testing framework)
    eprintln!("WARNING: No ROM found, using empty ROM");
    vec![0; 0x2000000]
}

/// Minimal CLI: `--rom <path>` plus the launcher-facing flags we accept but
/// defer honoring until their systems exist.
fn parse_args() -> (Option<String>, Vec<String>, u64) {
    let mut rom = None;
    let mut accepted = Vec::new();
    let mut auto_screenshot_frames = 0u64;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--rom" => rom = it.next(),
            "--auto-screenshot" => {
                if let Some(v) = it.next() {
                    auto_screenshot_frames = v.parse().unwrap_or(0);
                }
            }
            "--fullscreen" | "--vsync" | "--fast-forward" => accepted.push(arg),
            "--scale" | "--volume" | "--sample-rate" | "--bios" => {
                if let Some(v) = it.next() {
                    accepted.push(format!("{arg} {v}"));
                }
            }
            other => eprintln!("[mlss-player] ignoring unknown arg: {other}"),
        }
    }
    (rom, accepted, auto_screenshot_frames)
}

/// Update input state from keyboard event
fn update_input(input: &mut Input, event: &winit::event::KeyEvent) {
    use winit::keyboard::{KeyCode, PhysicalKey};
    use winit::event::ElementState;
    
    let pressed = matches!(event.state, ElementState::Pressed);
    
    match event.physical_key {
        PhysicalKey::Code(KeyCode::KeyZ) => input.a = pressed,
        PhysicalKey::Code(KeyCode::KeyX) => input.b = pressed,
        PhysicalKey::Code(KeyCode::ShiftLeft) => input.select = pressed,
        PhysicalKey::Code(KeyCode::Enter) => input.start = pressed,
        PhysicalKey::Code(KeyCode::ArrowRight) => input.right = pressed,
        PhysicalKey::Code(KeyCode::ArrowLeft) => input.left = pressed,
        PhysicalKey::Code(KeyCode::ArrowUp) => input.up = pressed,
        PhysicalKey::Code(KeyCode::ArrowDown) => input.down = pressed,
        PhysicalKey::Code(KeyCode::KeyA) => input.r = pressed,
        PhysicalKey::Code(KeyCode::KeyS) => input.l = pressed,
        _ => {}
    }
}

fn main() {
    env_logger::init();

    let event_loop = EventLoop::new().unwrap();

    let (_rom, _accepted, auto_screenshot_frames) = parse_args();
    let mut app = App::new(auto_screenshot_frames);

    event_loop.run_app(&mut app).unwrap();
}