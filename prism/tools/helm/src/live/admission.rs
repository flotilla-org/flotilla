//! The same CPU and GPU checks guard interactive edits and scheduled cues.
use super::*;
use prism_world::rehearsal::Revision;
use std::time::Duration;
pub(super) mod edits;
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
    revision: Revision,
    pub at: Option<u64>,
    pub text: String,
    pub change: Result<Option<Candidate>, String>,
}

/// Scheduled replay visits every frame. Interactive clocks can skip source
/// ticks between draws, so a cue is a threshold there.
pub(super) enum Boundary {
    Draw(u64),
    Frame(u64),
}

impl Boundary {
    fn decision(&self, at: Option<u64>) -> Option<Result<(), &'static str>> {
        let Some(at) = at else { return Some(Ok(())) };
        match *self {
            Self::Draw(n) | Self::Frame(n) if n < at => None,
            Self::Frame(n) if n > at => Some(Err("missed cue")),
            _ => Some(Ok(())),
        }
    }
}

#[test]
fn a_draw_can_cross_a_cue_but_a_script_cannot_retroactively_hit_one() {
    assert_eq!(Boundary::Draw(59).decision(Some(60)), None);
    assert_eq!(Boundary::Draw(61).decision(Some(60)), Some(Ok(())));
    assert_eq!(Boundary::Frame(60).decision(Some(60)), Some(Ok(())));
    assert_eq!(
        Boundary::Frame(61).decision(Some(60)),
        Some(Err("missed cue"))
    );
}

pub(super) struct Inbox {
    source: Rehearsal<Offer>,
    pending: Option<Offer>,
}

impl Inbox {
    pub(super) fn open(stage: &Stage, limit: usize) -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("HELM_BINDING")?);
        let mut check = checker(stage, limit);
        let source = Rehearsal::watch_versioned(path, move |source, revision| {
            let (at, raw) = unpack(source);
            let text = raw.to_owned();
            let change = (|| {
                if text.trim() == "null" {
                    return Ok(None);
                }
                let (candidate, _) = check(&text, true)?;
                Ok(Some(candidate))
            })();
            if let Err(reason) = &change {
                eprintln!("Prism recipe rejected: {reason}");
            }
            Ok(Offer {
                revision,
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
        })
    }

    pub(super) fn due(&mut self, boundary: Boundary) -> Option<Offer> {
        self.source.adopt(&mut self.pending);
        let offer = self.pending.as_ref()?;
        let decision = boundary.decision(offer.at)?;
        let mut offer = self.pending.take()?;
        if !offer.revision.is_current() {
            offer.change = Err("superseded while pending".into());
        } else if let Err(reason) = decision {
            offer.change = offer.change.and_then(|_| Err(reason.into()));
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
