use wgpu::*;
fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            return v;
        }
        std::thread::yield_now();
    }
}

const W: u32 = 1920;
const H: u32 = 1080;
const SOURCE: &str = include_str!("../../src/world.wgsl");

// Clone just develop so the fragment entry keeps its original shader.
fn tiled() -> String {
    if std::env::args().any(|arg| arg == "--direct") {
        let kernel = include_str!("tile.wgsl");
        let output = kernel.lines().next().unwrap();
        let tail = kernel.split_once("glowIndex=lane;").unwrap().1;
        return format!(
            "{SOURCE}\n{output}
@compute @workgroup_size(16,16)
fn tiled(@builtin(global_invocation_id) g:vec3u){{
    let dims=textureDimensions(image_0);
    if(any(g.xy>=dims)){{return;}}
    {tail}"
        );
    }
    let body = &SOURCE[SOURCE.find("fn develop_0(").unwrap()..];
    let head = body
        .split("var _S537 :")
        .next()
        .unwrap()
        .replace("fn develop_0", "fn tiledDevelop");
    let tail = body
        .split_once("var hdr_1 :")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    let kernel = include_str!("tile.wgsl").replace("develop_0(", "tiledDevelop(");
    format!("{SOURCE}\n{head}
let i=glowIndex;
let glow=horizontal[i]+2.*horizontal[i+32]+3.*horizontal[i+64]+2.*horizontal[i+96]+horizontal[i+128];
let hdr_0=encoded_0+glow*(0.34/81.);
var hdr_1 :{tail}
}}
{kernel}")
}
fn main() {
    println!(
        "compute mode {}",
        std::env::args().nth(1).unwrap_or_else(|| "shared".into())
    );
    let adapter = block_on(Instance::default().request_adapter(&Default::default())).unwrap();
    println!("{:?}", adapter.get_info());
    let (d, q) = block_on(adapter.request_device(&Default::default())).unwrap();
    let size = Extent3d {
        width: W,
        height: H,
        depth_or_array_layers: 1,
    };
    let texture = |format, usage| {
        d.create_texture(&TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let input = texture(
        TextureFormat::Rgba16Float,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    let fmt = TextureFormat::Rgba8Unorm;
    let out = texture(
        fmt,
        TextureUsages::STORAGE_BINDING | TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
    );
    let iv = input.create_view(&Default::default());
    let ov = out.create_view(&Default::default());
    // Binary16 bit patterns. Thin HDR lights, gradient, depth steps, sky and impulses.
    let mut pixels = vec![];
    for y in 0..H {
        for x in 0..W {
            let a: u16 = if y < 210 {
                0
            } else if (x / 144 + y / 99) % 2 == 0 {
                0x3000
            } else {
                0x2800
            };
            let base = 0x2000 + (x * 8) as u16;
            pixels.push(if (x + 3 * y) % 127 < 3 || (x % 83 == 0 && y % 67 == 0) {
                [0x4800, 0x4000, 0x3800, a]
            } else {
                [base, 0x3400, 0x3c00 - (y * 6) as u16, a]
            });
        }
    }
    q.write_texture(
        input.as_image_copy(),
        bytemuck::cast_slice(&pixels),
        TexelCopyBufferLayout {
            bytes_per_row: Some(W * 8),
            ..Default::default()
        },
        size,
    );
    let mut frame = [[0f32; 4]; 132];
    frame[2] = [0.5, 0.1, 1., 1.];
    frame[14] = [0., 40., 1. / W as f32, 1. / H as f32];
    frame[18] = [1., 1., 0., 0.];
    frame[130] = [1.; 4];
    use wgpu::util::DeviceExt;
    let uni = d.create_buffer_init(&util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&frame),
        usage: BufferUsages::UNIFORM,
    });
    let sampler = d.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..Default::default()
    });
    let shader = |s: String| {
        d.create_shader_module(ShaderModuleDescriptor {
            label: None,
            source: ShaderSource::Wgsl(s.into()),
        })
    };
    let module = shader(SOURCE.to_owned());
    let render = d.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: VertexState {
            module: &module,
            entry_point: Some("screen"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("finish"),
            targets: &[Some(fmt.into())],
            compilation_options: Default::default(),
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let compute = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader(tiled()),
        entry_point: Some("tiled"),
        compilation_options: PipelineCompilationOptions {
            // All 576 bright and 384 horizontal entries are written before
            // their first read, including on the partial bottom tile.
            zero_initialize_workgroup_memory: std::env::args().any(|arg| arg == "--zero"),
            ..Default::default()
        },
        cache: None,
    });
    let bind = |layout: &BindGroupLayout, entries: &[BindGroupEntry]| {
        d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout,
            entries,
        })
    };
    let groups = [false, true].map(|c| {
        let layout = |i| {
            if c {
                compute.get_bind_group_layout(i)
            } else {
                render.get_bind_group_layout(i)
            }
        };
        let entries = [
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::Sampler(&sampler),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(&iv),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(&ov),
            },
        ];
        (
            bind(
                &layout(0),
                &[BindGroupEntry {
                    binding: 0,
                    resource: uni.as_entire_binding(),
                }],
            ),
            bind(&layout(1), &entries[..if c { 3 } else { 2 }]),
        )
    });
    let run = |c: usize, count: usize| {
        let mut e = d.create_command_encoder(&Default::default());
        let (a, b) = &groups[c];
        for _ in 0..count {
            if c == 1 {
                let mut p = e.begin_compute_pass(&Default::default());
                p.set_pipeline(&compute);
                p.set_bind_group(0, a, &[]);
                p.set_bind_group(1, b, &[]);
                p.dispatch_workgroups(W.div_ceil(16), H.div_ceil(16), 1);
            } else {
                let mut p = e.begin_render_pass(&RenderPassDescriptor {
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &ov,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                p.set_pipeline(&render);
                p.set_bind_group(0, a, &[]);
                p.set_bind_group(1, b, &[]);
                p.draw(0..3, 0..1);
            }
        }
        let commands = e.finish();
        let start = std::time::Instant::now();
        q.submit([commands]);
        d.poll(PollType::wait_indefinitely()).unwrap();
        start.elapsed().as_secs_f64() * 1000. / count as f64
    };
    let [a, b] = [0, 1].map(|c| {
        run(c, 12);
        let buf = d.create_buffer(&BufferDescriptor {
            label: None,
            size: (W * H * 4) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut e = d.create_command_encoder(&Default::default());
        e.copy_texture_to_buffer(
            out.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buf,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(W * 4),
                    ..Default::default()
                },
            },
            size,
        );
        q.submit([e.finish()]);
        buf.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        let v = buf.slice(..).get_mapped_range().unwrap().to_vec();
        buf.unmap();
        v
    });
    let mut hist = [0usize; 256];
    for (x, y) in a.iter().zip(&b) {
        hist[x.abs_diff(*y) as usize] += 1;
    }
    println!(
        "byte errors {:?}; baseline range {:?}..{:?}",
        &hist[..=hist.iter().rposition(|&n| n > 0).unwrap()],
        a.iter().min(),
        a.iter().max()
    );
    for i in 0..12 {
        let mut ms = [0.; 2];
        for c in [i % 2, 1 - i % 2] {
            ms[c] = run(c, 24);
        }
        println!("pair {i} render {:.5} compute {:.5}", ms[0], ms[1]);
    }
}
