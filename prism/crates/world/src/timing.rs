//! Diagnostic only. Resolve after the last camera has submitted. The wait
//! and counter instrumentation make these runs unsuitable for frame budgets.
use wgpu::*;

pub struct Timing {
    ablation: Option<String>,
    queries: QuerySet,
    lens: Option<&'static str>,
    passes: Vec<Pass>,
    resolve: Buffer,
    read: Buffer,
}

struct Pass {
    lens: Option<&'static str>,
    label: &'static str,
    audience: bool,
    continuation: bool,
    station: Option<u32>,
}

impl Timing {
    pub fn new(device: &Device) -> Self {
        // Primary, four observer lenses and one final strip composition.
        // Leave room for the passes of host layers.
        const COUNT: u32 = 2 * 128;
        let buffer = |usage| {
            device.create_buffer(&BufferDescriptor {
                label: Some("Prism pass clock"),
                size: u64::from(COUNT) * 8,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            ablation: None,
            queries: device.create_query_set(&QuerySetDescriptor {
                label: Some("Prism passes"),
                ty: QueryType::Timestamp,
                count: COUNT,
            }),
            lens: None,
            passes: Vec::with_capacity(COUNT as usize / 2),
            resolve: buffer(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC),
            read: buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST),
        }
    }

    /// Diagnostic only. Keep attachment operations and timestamps while isolating work.
    pub fn ablation(&mut self, pass: &str) -> Result<(), &'static str> {
        match pass {
            "reflection" | "refraction" | "world" | "develop" | "pixel" | "water" | "spray" => {
                self.ablation = Some(format!("Prism {pass}"));
                Ok(())
            }
            _ => Err("expected reflection, refraction, world, develop, pixel, water or spray"),
        }
    }

    pub(crate) fn omits(&self, label: &str) -> bool {
        self.ablation.as_deref() == Some(label)
    }

    pub fn lens(&mut self, name: &'static str) {
        self.lens = Some(name);
    }

    pub fn mark(
        &mut self,
        label: &'static str,
        audience: bool,
        continuation: bool,
        station: Option<u32>,
    ) -> RenderPassTimestampWrites<'_> {
        let start = 2 * self.passes.len() as u32;
        assert!(
            start + 2 <= self.queries.count(),
            "resolve Prism timestamps before another frame"
        );
        self.passes.push(Pass {
            lens: self.lens,
            label,
            audience,
            continuation,
            station,
        });
        RenderPassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(start),
            end_of_pass_write_index: Some(start + 1),
        }
    }

    #[cfg(test)]
    pub(crate) fn labels(&self) -> impl Iterator<Item = &str> {
        self.passes.iter().map(|p| p.label)
    }

    /// Microseconds per pass in submission order, NaN where Metal returned
    /// an unusable pair. Passes can overlap on a tile-based GPU.
    pub fn measure(
        &mut self,
        device: &Device,
        queue: &Queue,
    ) -> Result<Vec<(&'static str, f64)>, Box<dyn std::error::Error>> {
        Ok(self
            .resolve(device, queue)?
            .into_iter()
            .map(|(pass, us)| (pass.label, us))
            .collect())
    }

    pub fn report(
        &mut self,
        device: &Device,
        queue: &Queue,
        frame: usize,
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (pass, us) in self.resolve(device, queue)? {
            let label = pass.label;
            if let Some(lens) = pass.lens {
                println!("pass,{frame},{lens},{label},{us:.3}");
                continue;
            }
            println!(
                "gpu {frame} {} {} {} {label} {us:.2}",
                pass.audience as u8,
                pass.continuation as u8,
                pass.station.map_or_else(|| "-".into(), |id| id.to_string())
            );
        }
        Ok(())
    }

    fn resolve(
        &mut self,
        device: &Device,
        queue: &Queue,
    ) -> Result<Vec<(Pass, f64)>, Box<dyn std::error::Error>> {
        let n = 2 * self.passes.len() as u32;
        if n == 0 {
            return Ok(Vec::new());
        }
        // Let Metal finish writing the last fragment sample before resolving.
        device.poll(PollType::wait_indefinitely())?;
        let bytes = u64::from(n) * 8;
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.resolve_query_set(&self.queries, 0..n, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.read, 0, bytes);
        queue.submit([encoder.finish()]);
        let slice = self.read.slice(..bytes);
        slice.map_async(MapMode::Read, |r| r.unwrap());
        device.poll(PollType::wait_indefinitely())?;
        let values = slice.get_mapped_range()?;
        let mut out = Vec::with_capacity(self.passes.len());
        for (pass, pair) in self.passes.drain(..).zip(values.as_chunks::<16>().0.iter()) {
            let start = u64::from_ne_bytes(pair[..8].try_into()?);
            let end = u64::from_ne_bytes(pair[8..].try_into()?);
            // Some Metal drivers return incomplete or inverted timestamps.
            // Mark those as missing rather than a zero-cost pass.
            let us = if start > 0 && end > start && end != u64::MAX {
                (end - start) as f64 * queue.get_timestamp_period() as f64 / 1000.
            } else {
                f64::NAN
            };
            out.push((pass, us));
        }
        self.lens = None;
        drop(values);
        self.read.unmap();
        Ok(out)
    }
}
