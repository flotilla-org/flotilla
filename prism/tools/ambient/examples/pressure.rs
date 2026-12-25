//! Disposable local publisher for the lease rehearsal. No GPU and no input.
use jackstay::{
    acquisition::arena::{ArenaConfig, FrameDescriptor},
    input::{Config, Outcome, Work},
    local::{Endpoint, Scope, Transport},
    model::{ColorSpace, DamageKind, FrameSyncKind, PixelFormat},
};
use jackstay_producer::{Builder, Frame, Producer};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::time::{Duration, Instant};

struct Pressure {
    mode: Arc<AtomicU8>,
    sequence: u64,
    next: Instant,
}

impl Producer for Pressure {
    fn execute(&mut self, _: Work) -> Outcome {
        Outcome::Unsupported
    }

    fn frame(&mut self) -> Option<Frame> {
        let now = Instant::now();
        if now < self.next {
            return None;
        }
        self.next = now + Duration::from_millis(8);
        self.sequence += 1;
        if self.sequence % 50 == 1 {
            eprintln!("generated {}", self.sequence);
        }
        let mode = self.mode.load(Ordering::Relaxed);
        let wide = mode == 1;
        let width = if wide { 641 } else { 640 };
        let stride = if mode == 2 { 8192 } else { width * 4 };
        let pixel = if mode != 0 {
            [0, 255, 0, 255]
        } else {
            [230, (self.sequence % 60) as u8, 30, 255]
        };
        Some(Frame {
            descriptor: FrameDescriptor {
                width,
                height: 360,
                stride,
                pixel_format: PixelFormat::Rgba8Unorm as u32,
                color_space: ColorSpace::Srgb as u32,
                damage_kind: DamageKind::FullFrame as u32,
                sync_kind: FrameSyncKind::CpuCopyComplete as u32,
                sequence: self.sequence,
                ..Default::default()
            },
            bytes: pixel.repeat(stride as usize / 4 * 360),
        })
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let name = args.next().ok_or("expected endpoint")?;
    let initial = match args.next().as_deref() {
        Some("wide") => 1,
        Some("fast") => 0,
        Some("arena") => 2,
        _ => return Err("expected wide, fast or arena".into()),
    };
    let mode = Arc::new(AtomicU8::new(initial));
    let endpoint = Endpoint::new(Scope::User, &name, Transport::LocalStream)?;
    let arena = ArenaConfig {
        resource_capacity: 6,
        retained_history: 1,
        producer_reserve: 1,
        payload_capacity: if initial == 2 {
            8192 * 360
        } else {
            641 * 360 * 4
        },
        memory_budget: 64 * 1024 * 1024,
        max_incarnations: 4,
        drain_timeout: Duration::from_secs(2),
    };
    let source = Builder::new(
        endpoint,
        arena,
        Config::default(),
        Pressure {
            mode: mode.clone(),
            sequence: 0,
            next: Instant::now(),
        },
    )
    .without_input()
    .max_connections(1)
    .start_on_demand()?;
    println!("ready");
    let mut command = String::new();
    if std::io::stdin().read_line(&mut command)? > 0 {
        mode.store(
            match command.trim() {
                "arena" => 2,
                "wide" => 1,
                _ => return Err("unknown mode".into()),
            },
            Ordering::Relaxed,
        );
        std::io::stdin().read_line(&mut String::new())?;
    }
    source.stop()?;
    Ok(())
}
