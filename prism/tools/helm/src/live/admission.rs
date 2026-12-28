//! The same CPU and GPU checks guard interactive edits and scheduled cues.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
mod preview;
pub(crate) struct Candidate {
    pub(crate) relationship: Relationship,
    pub(crate) rehearsal_us: u128,
    pub(crate) vertices: usize,
    pub(crate) pipelines: usize,
    pub(crate) bytes: usize,
}

pub(crate) fn rehearse(text: &str) -> Result<Candidate, String> {
    let start = Instant::now();
    let mut relationship = Relationship::compile(text)?;
    if relationship.occurrence() != "orbiting" {
        return Err("placement unavailable".into());
    }
    let mut mesh = Mesh::default();
    let mark = mesh.geometry_mark();
    let mount = Mount {
        at: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    let mut vertices = 0;
    let mut bytes = 0;
    for tick in 114..474 {
        mesh.rewind_geometry(mark);
        let sample = signal(tick);
        let output = relationship.apply("orbiting", sample);
        relationship.append("orbiting", sample, mount, &mut mesh);
        bytes = bytes.max(
            std::mem::size_of_val(mesh.vertices.as_slice())
                + std::mem::size_of_val(mesh.indices.as_slice()),
        );
        vertices = vertices.max(mesh.vertices.len());
        if !output
            .faders
            .iter()
            .chain(&output.pads)
            .all(|x| (0.0..=1.).contains(x))
            || mesh
                .vertices
                .iter()
                .any(|v| v.position.iter().any(|x| !x.is_finite()))
        {
            return Err("invalid rehearsal pose".into());
        }
    }
    Ok(Candidate {
        relationship,
        rehearsal_us: start.elapsed().as_micros(),
        vertices,
        pipelines: 0,
        bytes,
    })
}

pub(crate) fn checker(
    stage: &Stage,
    limit: usize,
) -> impl FnMut(&str, bool) -> Result<(Candidate, Vec<TextureView>), String> + Send + 'static {
    let share = std::env::var("HELM_SHARE").as_deref() == Ok("1");
    let build = preview::builder(stage, share);
    let mut preview = None;
    let max = std::env::var("HELM_PREVIEW_MS")
        .ok()
        .map(|v| Duration::from_millis(v.parse().expect("HELM_PREVIEW_MS needs milliseconds")));
    move |text, release| {
        let start = Instant::now();
        let mut candidate = rehearse(text)?;
        if candidate.bytes > limit {
            return Err("geometry budget exceeded".into());
        }
        let within_budget = || {
            if max.is_some_and(|budget| start.elapsed() > budget) {
                Err("preview time budget exceeded".to_owned())
            } else {
                Ok(())
            }
        };
        within_budget()?;
        let result = preview
            .get_or_insert_with(&build)
            .render(&mut candidate, within_budget);
        if share && release {
            preview.take();
        }
        let targets = result?;
        within_budget()?;
        candidate.rehearsal_us = start.elapsed().as_micros();
        Ok((candidate, targets))
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Cue<'a> {
    at: u64,
    #[serde(borrow)]
    recipe: &'a serde_json::value::RawValue,
}

// Keep the original JSON so duplicate bindings reach the same validator
// whether a recipe arrives on its own or with a scheduled cue.
fn unpack(source: &str) -> (Option<u64>, &str) {
    match serde_json::from_str::<Cue>(source) {
        Ok(cue) => (Some(cue.at), cue.recipe.get()),
        Err(_) => (None, source),
    }
}

pub(super) struct Offer {
    generation: u64,
    pub at: Option<u64>,
    pub text: String,
    pub change: Result<Option<Candidate>, String>,
}

pub(super) struct Inbox {
    source: Rehearsal<Offer>,
    pending: Option<Offer>,
    generation: Arc<AtomicU64>,
}

impl Inbox {
    pub(super) fn open(stage: &Stage, limit: usize) -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("HELM_BINDING")?);
        let mut check = checker(stage, limit);
        let file = path.clone();
        let generation = Arc::new(AtomicU64::new(0));
        let latest = generation.clone();
        let source = Rehearsal::watch(path, move |source| {
            let generation = latest.fetch_add(1, Ordering::AcqRel) + 1;
            let (at, raw) = unpack(source);
            let text = raw.to_owned();
            let change = (|| {
                if text.trim() == "null" {
                    return Ok(None);
                }
                let (candidate, _) = check(&text, true)?;
                // An atomic rename during a long rehearsal supersedes its result.
                use std::io::Read;
                let mut bytes = Vec::new();
                fs::File::open(&file)
                    .and_then(|f| f.take(65537).read_to_end(&mut bytes))
                    .map_err(|e| e.to_string())?;
                if bytes != source.as_bytes() {
                    return Err("superseded during preview".into());
                }
                Ok(Some(candidate))
            })();
            if let Err(reason) = &change {
                eprintln!("Prism recipe rejected: {reason}");
            }
            Ok(Offer {
                generation,
                at,
                text,
                change,
            })
        })
        .map_err(|e| eprintln!("Binding unavailable: {e}"))
        .ok()?;
        Some(Self {
            source,
            pending: None,
            generation,
        })
    }

    pub(super) fn due(&mut self, frame: u64) -> Option<Offer> {
        self.source.adopt(&mut self.pending);
        let offer = self.pending.as_ref()?;
        if offer.at.is_some_and(|at| frame < at) {
            return None;
        }
        let mut offer = self.pending.take()?;
        if offer.generation != self.generation.load(Ordering::Acquire) {
            offer.change = Err("superseded while pending".into());
        } else if offer.change.is_ok() && offer.at.is_some_and(|at| frame > at) {
            offer.change = Err("missed cue".into());
        }
        Some(offer)
    }
}

#[test]
fn envelope_preserves_duplicate_names_for_rejection() {
    let bare = r#"{"occurrence":"orbiting","follow":"strip-1","signals":{"bindings":{"wing.fold":{"source":"strip-2"},"wing.fold":{"source":"strip-3"}}}}"#;
    let text = format!(r#"{{"at":108,"recipe":{bare}}}"#);
    assert_eq!(unpack(&text), (Some(108), bare));
    assert!(Relationship::compile(unpack(&text).1).is_err());
    let unknown = r#"{"at":2,"recipe":null,"oops":false}"#;
    assert!(Relationship::compile(unpack(unknown).1).is_err());
}
