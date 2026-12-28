//! A second host. Shot Viewer supplies the device, lens overrides, time and target.
mod dawn;
#[path = "delivery/feed.rs"]
mod feed;
#[path = "live/demand/observation.rs"]
mod observation;
#[path = "delivery/proof.rs"]
mod proof;
use feed::Feed;
#[cfg(test)]
use instrument::signal;
use prism_world::rehearsal::Rehearsal;
use std::path::PathBuf;
#[allow(
    dead_code,
    reason = "Samples come from the recorded take rather than the synthetic source"
)]
mod instrument;
mod panel_film;
#[allow(
    dead_code,
    reason = "Film export has no pointer events or depth picking"
)]
mod relationship;
use glam::{vec3, Mat3, Vec3};
use instrument::{Mount, Sample, MM};
use prism_panels::study::{self, Port};
use prism_world::{Camera, Composition, Mesh, Sun, ViewRole};
use relationship::Relationship;

use jackstay::{
    acquisition::arena::{AcquireOutcome, ArenaConfig, PublishOutcome},
    model::{ColorSpace, PixelFormat},
    native::{
        arena::NativeArenaProducer,
        macos::{IoSurface, MacosFrameBackend, SharedEventHandle},
        NativeStreamParams,
    },
};
use prism_shot_viewer::{Desk, Draw};
use std::time::{Duration, Instant};
use wgpu::*;

#[derive(Clone, serde::Deserialize)]
struct Take {
    frames: Vec<Frame>,
}
#[derive(Clone, serde::Deserialize)]
struct Frame {
    input: Sample,
}

const FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
const SIZE: [u32; 2] = [1280, 720];

#[path = "delivery/independent.rs"]
mod independent;

fn arena() -> NativeArenaProducer<MacosFrameBackend> {
    let [width, height] = SIZE;
    NativeArenaProducer::new(
        MacosFrameBackend::new().unwrap(),
        NativeStreamParams {
            width,
            height,
            pixel_format: PixelFormat::Rgba8Unorm,
            color_space: ColorSpace::Srgb,
            modifier: 0,
        },
        ArenaConfig {
            resource_capacity: 10,
            retained_history: 1,
            producer_reserve: 1,
            payload_capacity: 0,
            memory_budget: 64 << 20,
            max_incarnations: 1,
            drain_timeout: Duration::from_secs(2),
        },
    )
    .unwrap()
}

// Both routes must encode the same panel, format, lens and lighting.
// The author is stateless across exposures, so a host with this model can
// cover a source transition without continuing retired control values.
fn panel(device: &Device) -> impl FnMut(&Device, &Queue, &Texture, panel_film::Exposure) -> Camera {
    let mut renderer = prism_world::Renderer::with_options(device, FORMAT, Default::default());
    let mut scene = panel_film::scene(device).unwrap();
    move |device, queue, texture, exposure| {
        let view = texture.create_view(&Default::default());
        scene(
            &mut Desk {
                device,
                queue,
                renderer: &mut renderer,
                target: &view,
                size: SIZE,
            },
            exposure,
        )
    }
}

fn local_target(device: &Device) -> Texture {
    let [width, height] = SIZE;
    device.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn setup(device: &Device, mut feed: Feed, frames: bool, stepped: bool) -> Draw {
    let local = (!frames).then(|| local_target(device));
    let mut producer = arena();
    let consumer = producer.attach(6).unwrap().into_consumer().unwrap();
    let mut slots = None;
    let mut scene = panel(device);
    let mut blitter = None;
    let mut cursor = 0;
    let mut seq = 0;
    let mut previous = None;
    let mut proof = proof::Proof::open(device, &feed);
    Box::new(move |desk, seconds, fixed| {
        let start = Instant::now();
        let interval = previous
            .replace(start)
            .map_or(0, |prev| start.duration_since(prev).as_micros());
        let d = desk.device;
        let q = desk.queue;
        let blitter = blitter
            .get_or_insert_with(|| util::TextureBlitter::new(d, desk.target.texture().format()));
        let slots =
            slots.get_or_insert_with(|| jackstay_wgpu::slots::Targets::render_attachments(d, q));
        let reading = feed.read(seq, (!stepped).then_some(seconds));
        feed.trace(reading.frame, Some(reading));
        let feed::Reading {
            frame,
            seconds,
            sample,
            ..
        } = reading;
        let mut camera = None;
        let mut render = |texture: &Texture| {
            camera = Some(scene(
                d,
                q,
                texture,
                panel_film::Exposure {
                    seconds,
                    fixed,
                    frame,
                    sample,
                    off: false,
                },
            ));
        };
        seq += 1;
        let mut copy = |source: &Texture| {
            if let Some(proof) = &mut proof {
                proof.record(d, q, source, reading);
            }
            let mut encoder = d.create_command_encoder(&Default::default());
            blitter.copy(
                d,
                &mut encoder,
                &source.create_view(&Default::default()),
                desk.target,
            );
            q.submit([encoder.finish()]);
        };
        if frames {
            // SAFETY: the scene draws a full RGBA8 image on q and retains no view.
            let published = unsafe {
                slots.publish(&mut producer, 0, |texture| {
                    render(texture);
                    Ok(())
                })
            }
            .unwrap();
            let PublishOutcome::Published { cursor: next } = published else {
                panic!("producer saturated at {seq}")
            };
            let AcquireOutcome::Frame(lease) = consumer.acquire_latest(cursor).unwrap() else {
                panic!("missing frame at {seq}")
            };
            assert_eq!(next, lease.descriptor().cursor);
            assert_eq!(lease.descriptor().producer_drop_count, 0);
            cursor = next;
            let native = lease
                .native_resources::<IoSurface, SharedEventHandle>()
                .unwrap();
            // SAFETY: this exact image was just fully written on the same device
            // and queue. Queue order supplies the dependency in this local test.
            // Hold the slot until the sampling submission completes.
            let image = unsafe { jackstay_wgpu::slots::sampled_rgba8(d, native.surface) }.unwrap();
            copy(&image);
            q.on_submitted_work_done(move || drop(lease));
        } else {
            let texture = local.as_ref().unwrap();
            render(texture);
            copy(texture);
        }
        println!("{seq},{frame},{interval},{}", start.elapsed().as_micros());
        camera.unwrap()
    })
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("publish") {
        return independent::serve();
    }
    let path = std::env::var_os("HELM_OBSERVATIONS").map(PathBuf::from);
    let take = if path.is_some() {
        if std::env::args().nth(1).as_deref() != Some("window")
            || std::env::var_os("HELM_TAKE").is_some()
        {
            return Err("live observations require a window and no replay take".into());
        }
        None
    } else {
        let take: Take =
            serde_json::from_reader(std::fs::File::open(std::env::var("HELM_TAKE")?)?)?;
        assert!(!take.frames.is_empty());
        Some(take)
    };
    let mode = std::env::var("HELM_DELIVERY")?;
    let frames = match mode.as_str() {
        "independent" | "process" => false,
        "pose" => false,
        "frame" => true,
        _ => return Err("expected pose, frame, independent or process".into()),
    };
    let make = move |device: &Device, stepped| {
        let feed = Feed::open(take.clone(), path.clone());
        if matches!(mode.as_str(), "independent" | "process") {
            independent::setup(device, feed, stepped, mode == "process")
        } else {
            setup(device, feed, frames, stepped)
        }
    };
    if std::env::args().nth(1).as_deref() == Some("window") {
        prism_shot_viewer::Film {
            title: "Helm delivery",
            duration: 6.,
            restart_resumes: false,
            options: Default::default(),
        }
        .run(&["unattended".into()], move |device| make(device, true));
        Ok(())
    } else {
        prism_shot_viewer::export("delivery", 6., Default::default(), |device, _| {
            Ok(make(device, false))
        })
    }
}
