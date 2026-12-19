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
mod renderer;

use mlss_gba::{Gba, FrameSink, FrameBuffer, Input};
use mlss_ppu;
use winit::event_loop::{EventLoop, ActiveEventLoop};
use winit::window::Window;
use winit::event::{Event, WindowEvent, KeyEvent};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::application::ApplicationHandler;

struct App {
    gba: Option<Gba>,
    window: Option<Window>,
    renderer: Option<renderer::Renderer>,
    instance: wgpu::Instance,
    frame_count: u64,
}

impl App {
    fn new() -> Self {
        Self {
            gba: None,
            window: None,
            renderer: None,
            instance: wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::PRIMARY,
                ..Default::default()
            }),
            frame_count: 0,
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            let window = event_loop.create_window(Window::default_attributes()
                .with_title("Mario & Luigi: Superstar Saga — Native Recomp")
                .with_inner_size(winit::dpi::PhysicalSize::new(480, 320))
            ).unwrap();
            let window_ptr: *mut Window = Box::into_raw(Box::new(window));
            let surface = self.instance.create_surface(unsafe { &*window_ptr }).unwrap();
            self.window = Some(unsafe { std::ptr::read(window_ptr) });
            
            // Create GBA hardware with ROM
            let (rom_path, _accepted_args) = parse_args();
            let rom = load_rom(rom_path.as_deref());
            let mut gba = Gba::new(rom);
            gba.boot();
            
            // Initialize CPU state - start at entry point 0x080000C0 (ARM mode)
            unsafe {
                g_cpu.R[15] = 0x080000C0;
                g_cpu.cpsr = 0xD3; // ARM mode, IRQ/FIQ disabled, System mode
            }
            
            // Set GBA hardware for runtime — must take the pointer AFTER moving
            // gba into self.gba so the pointer remains valid.
            self.gba = Some(gba);
            let gba_ptr = self.gba.as_mut().unwrap() as *mut Gba;
            runtime_set_gba_hardware(gba_ptr);
            
            // Initialize renderer with the surface (share App's wgpu Instance so
            // the surface and adapter come from the same instance).
            self.renderer = Some(pollster::block_on(renderer::Renderer::new(&self.instance, surface, 480, 320)).unwrap());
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
                if let Some(gba) = &mut self.gba {
                    update_input(&mut gba.input, &event);
                }
            }
            WindowEvent::RedrawRequested => {
                // Run one frame: execute translated code until frame boundary
                if let Some(gba) = &mut self.gba {
                    run_frame(gba);
                    
                    // Render frame using mlss-ppu via GBA's frame buffer
                    if let Some(renderer) = &mut self.renderer {
                        // Get frame data from GBA
                        let frame_data = &gba.fb.0;
                        if let Err(e) = renderer.render(frame_data) {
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

/// Load ROM from file
fn load_rom(override_path: Option<&str>) -> Vec<u8> {
    // --rom from the launcher takes precedence.
    if let Some(p) = override_path {
        match std::fs::read(p) {
            Ok(rom) => {
                eprintln!("Loaded ROM from {} ({} bytes)", p, rom.len());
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
            if rom.len() >= 0x2000000 { // 32MB minimum for MLSS
                eprintln!("Loaded ROM from {} ({} bytes)", path, rom.len());
                return rom;
            }
        }
    }

    // Create empty ROM for testing (will cause crashes but allows testing framework)
    eprintln!("WARNING: No ROM found, using empty ROM");
    vec![0; 0x2000000]
}

/// Minimal CLI: `--rom <path>` plus the launcher-facing flags we accept but
/// defer honoring until their systems exist.
fn parse_args() -> (Option<String>, Vec<String>) {
    let mut rom = None;
    let mut accepted = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--rom" => rom = it.next(),
            "--fullscreen" | "--vsync" | "--fast-forward" => accepted.push(arg),
            "--scale" | "--volume" | "--sample-rate" | "--bios" => {
                if let Some(v) = it.next() {
                    accepted.push(format!("{arg} {v}"));
                }
            }
            other => eprintln!("[mlss-player] ignoring unknown arg: {other}"),
        }
    }
    (rom, accepted)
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

/// Run one frame: execute translated code until frame boundary
fn run_frame(gba: &mut Gba) {
    // Execute translated code via dispatch loop
    // The dispatch_loop runs until is_frame_boundary() returns true
    dispatch_loop();
    
    // Advance hardware by one frame worth of cycles
    gba.sync(mlss_gba::CYCLES_PER_FRAME);
    
    // Render frame via mlss-ppu
    gba.fb.0.fill(0); // Clear
    mlss_ppu::render_frame(&gba.io.b, &gba.pal, &gba.vram, &gba.oam, &mut gba.fb.0);
    gba.frame_ready = true;
}

fn main() {
    env_logger::init();

    let event_loop = EventLoop::new().unwrap();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::default());

    let mut app = App {
        window: None,
        renderer: None,
        instance,
        gba: None,
        frame_count: 0,
    };

    event_loop.run_app(&mut app).unwrap();
}