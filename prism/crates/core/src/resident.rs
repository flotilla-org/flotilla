//! Canonical part-local triangle stream. A frozen model shares one allocation
//! between vertex fetch and compute consumers on the same GPU.
use std::{
    ops::{Deref, DerefMut},
    sync::{Arc, OnceLock},
};
use wgpu::{util::DeviceExt, Buffer, BufferUsages, Device};

#[repr(C)]
#[derive(bytemuck::Pod, bytemuck::Zeroable, Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub base: [f32; 4],
    pub id: u32,
    pub print: u32,
}
#[derive(Default, Debug)]
struct Model {
    vertices: Vec<Vertex>,
    gpu: OnceLock<Buffer>,
}
impl Clone for Model {
    fn clone(&self) -> Self {
        Self {
            vertices: self.vertices.clone(),
            ..Self::default()
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct Geometry(Arc<Model>);
impl PartialEq for Geometry {
    fn eq(&self, b: &Self) -> bool {
        Arc::ptr_eq(&self.0, &b.0) || self.0.vertices == b.0.vertices
    }
}
impl Deref for Geometry {
    type Target = Vec<Vertex>;
    fn deref(&self) -> &Self::Target {
        &self.0.vertices
    }
}
impl DerefMut for Geometry {
    fn deref_mut(&mut self) -> &mut Self::Target {
        let data = Arc::make_mut(&mut self.0);
        data.gpu.take();
        &mut data.vertices
    }
}
impl Geometry {
    /// Shared by passes of one Stage. Recreate the Stage when its device changes.
    /// wgpu device IDs can repeat across instances, so never use them as cache keys.
    pub fn buffer(&self, d: &Device) -> Buffer {
        self.buffer_traced(d, false)
    }
    pub fn buffer_traced(&self, d: &Device, trace: bool) -> Buffer {
        if let Some(b) = self.0.gpu.get() {
            if trace {
                eprintln!("Resident reuse {} bytes", b.size());
            }
            return b.clone();
        }
        self.0
            .gpu
            .get_or_init(|| self.upload_traced(d, trace))
            .clone()
    }

    /// Private engines can reopen the same CPU scene on unrelated devices.
    pub fn upload(&self, d: &Device) -> Buffer {
        self.upload_traced(d, false)
    }
    pub fn upload_traced(&self, d: &Device, trace: bool) -> Buffer {
        let b = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Part-local triangles"),
            contents: bytemuck::cast_slice(&self.0.vertices),
            usage: BufferUsages::VERTEX | BufferUsages::STORAGE,
        });
        if trace {
            eprintln!(
                "Resident upload {} bytes, binding limit {}",
                b.size(),
                d.limits().max_storage_buffer_binding_size
            );
        }
        b
    }
}
