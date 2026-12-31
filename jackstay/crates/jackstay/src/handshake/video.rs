//! A video track's forms: how its frames can reach a consumer
//! (docs/design/native-video-tracks.md).
//!
//! The descriptor lists, in the producer's order of preference, every form
//! this incarnation can serve. The consumer selects one in its
//! [`Selected::form`](super::Selected::form), and the host echoes the form it
//! serves in [`Admission::form`](super::Admission::form). A video track with
//! an empty descriptor offers only [`Form::Cpu`], as every video track did
//! before forms. A consumer that names no form gets CPU frames.
//!
//! Unknown forms, formats and keys are skipped, as everywhere in v3, so a
//! producer can offer a form an older consumer does not import.

use serde::{Deserialize, Serialize};

use super::{Bytes, LIMITS};

/// How a video track's frames reach a consumer: a handle family and its
/// synchronisation, never a capture method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Form {
    /// The CPU arena (docs/design/acquisition-cpu-setup.md).
    Cpu,
    /// Shared D3D11 textures and a shared fence (docs/design/acquisition-d3d11.md).
    D3d11,
    /// IOSurfaces and an `MTLSharedEvent` (docs/design/acquisition-native-setup.md).
    Iosurface,
    /// Linux dmabufs.
    Dmabuf,
}

impl Form {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "cpu" => Self::Cpu,
            "d3d11" => Self::D3d11,
            "iosurface" => Self::Iosurface,
            "dmabuf" => Self::Dmabuf,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::D3d11 => "d3d11",
            Self::Iosurface => "iosurface",
            Self::Dmabuf => "dmabuf",
        }
    }
}

/// A pixel format a form can serve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Bgra8,
    Rgba8,
}

impl Format {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "bgra8" => Self::Bgra8,
            "rgba8" => Self::Rgba8,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bgra8 => "bgra8",
            Self::Rgba8 => "rgba8",
        }
    }
}

/// One form a producer offers, with what a consumer needs to know before
/// choosing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offered {
    pub form: Form,
    /// The formats this form can serve; empty when the form's own setup
    /// settles it, as CPU setup does.
    pub formats: Vec<Format>,
    /// D3D11 only, and required there: the adapter's LUID. A texture is only
    /// importable on the adapter it lives on.
    pub adapter: Option<[u8; 8]>,
    /// Dmabuf only, and required there: the DRM render node's `dev_t`.
    pub render_node: Option<u64>,
}

impl Offered {
    /// A form with no form-specific facts; D3D11 and dmabuf need theirs.
    pub fn new(form: Form) -> Self {
        Self {
            form,
            formats: Vec::new(),
            adapter: None,
            render_node: None,
        }
    }

    /// The facts its form requires are present, and no other form's are.
    fn complete(&self) -> bool {
        self.adapter.is_some() == (self.form == Form::D3d11) && self.render_node.is_some() == (self.form == Form::Dmabuf)
    }
}

/// The most forms one video track offers.
pub const MAX_FORMS: usize = 8;

/// A video track's descriptor: its forms, in the producer's order of
/// preference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub forms: Vec<Offered>,
}

impl Default for Descriptor {
    /// CPU frames only: what an empty descriptor means.
    fn default() -> Self {
        Self {
            forms: vec![Offered::new(Form::Cpu)],
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Wire {
    forms: Vec<WireForm>,
}

#[derive(Serialize, Deserialize)]
struct WireForm {
    form: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    formats: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adapter: Option<Bytes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    render_node: Option<u64>,
}

impl Descriptor {
    /// Read a video track's descriptor. Empty bytes mean CPU only. Forms and
    /// formats this build does not know are skipped, so the result may list
    /// no form at all: such a track offers nothing this consumer imports.
    pub fn decode(bytes: &Bytes) -> Result<Self, flotilla_cbor::Error> {
        if bytes.0.is_empty() {
            return Ok(Self::default());
        }
        let wire: Wire = flotilla_cbor::from_slice(&bytes.0, &LIMITS)?;
        let forms = wire
            .forms
            .into_iter()
            .filter_map(|form| {
                Some(Offered {
                    form: Form::named(&form.form)?,
                    formats: form.formats.iter().filter_map(|f| Format::named(f)).collect(),
                    adapter: match form.adapter {
                        None => None,
                        // A malformed LUID makes the form unusable, not the descriptor.
                        Some(Bytes(luid)) => Some(luid.try_into().ok()?),
                    },
                    render_node: form.render_node,
                })
            })
            .collect();
        Ok(Self { forms })
    }

    /// The descriptor's bytes for [`Track::descriptor`](super::Track::descriptor).
    pub fn encode(&self) -> Bytes {
        let wire = Wire {
            forms: self
                .forms
                .iter()
                .map(|offered| WireForm {
                    form: offered.form.as_str().to_owned(),
                    formats: offered.formats.iter().map(|f| f.as_str().to_owned()).collect(),
                    adapter: offered.adapter.map(|luid| Bytes(luid.to_vec())),
                    render_node: offered.render_node,
                })
                .collect(),
        };
        Bytes(flotilla_cbor::to_vec(&wire, &LIMITS).expect("a video descriptor encodes"))
    }

    /// The offered entry for `form`, if any.
    pub fn form(&self, form: Form) -> Option<&Offered> {
        self.forms.iter().find(|offered| offered.form == form)
    }

    /// Whether a host may offer this descriptor: one to [`MAX_FORMS`] forms,
    /// each at most once, each with exactly the facts its form requires, and
    /// nothing this build would skip.
    pub fn offerable(bytes: &Bytes) -> bool {
        let Ok(descriptor) = Self::decode(bytes) else { return false };
        let mut seen = std::collections::HashSet::new();
        // Re-encoding proves nothing was skipped: a host offers only what it knows.
        let known = bytes.0.is_empty() || descriptor.encode() == *bytes;
        known && (1..=MAX_FORMS).contains(&descriptor.forms.len()) && descriptor.forms.iter().all(|f| f.complete() && seen.insert(f.form))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d3d11() -> Offered {
        Offered {
            formats: vec![Format::Bgra8],
            adapter: Some([1, 2, 3, 4, 5, 6, 7, 8]),
            ..Offered::new(Form::D3d11)
        }
    }

    #[test]
    fn an_empty_descriptor_offers_cpu_only() {
        assert_eq!(Descriptor::decode(&Bytes::default()).unwrap(), Descriptor::default());
        assert!(Descriptor::offerable(&Bytes::default()));
    }

    #[test]
    fn forms_round_trip_in_order() {
        let descriptor = Descriptor {
            forms: vec![d3d11(), Offered::new(Form::Cpu)],
        };
        let bytes = descriptor.encode();
        assert_eq!(Descriptor::decode(&bytes).unwrap(), descriptor);
        assert!(Descriptor::offerable(&bytes));
    }

    #[test]
    fn unknown_forms_formats_and_keys_are_skipped() {
        let wire = future_descriptor(&[("future-form", &["bgra8"][..], None), ("cpu", &["bgra8", "yuv420"][..], None)]);
        let descriptor = Descriptor::decode(&wire).unwrap();
        assert_eq!(
            descriptor.forms,
            vec![Offered {
                formats: vec![Format::Bgra8],
                ..Offered::new(Form::Cpu)
            }]
        );
        // A host offers only what it knows.
        assert!(!Descriptor::offerable(&wire));
    }

    #[test]
    fn a_host_offers_each_form_once_with_its_facts() {
        let offerable = |forms: Vec<Offered>| Descriptor::offerable(&Descriptor { forms }.encode());
        assert!(!offerable(vec![]));
        assert!(!offerable(vec![Offered::new(Form::Cpu), Offered::new(Form::Cpu)]));
        assert!(!offerable(vec![Offered::new(Form::D3d11)]), "D3D11 without its adapter");
        assert!(!offerable(vec![Offered::new(Form::Dmabuf)]), "dmabuf without its render node");
        assert!(
            !offerable(vec![Offered {
                adapter: Some([0; 8]),
                ..Offered::new(Form::Cpu)
            }]),
            "an adapter on a form that has none"
        );
        assert!(offerable(vec![Offered {
            render_node: Some(0xe280),
            ..Offered::new(Form::Dmabuf)
        }]));
        assert!(offerable(vec![d3d11(), Offered::new(Form::Iosurface), Offered::new(Form::Cpu)]));
    }

    #[test]
    fn a_malformed_adapter_drops_only_its_form() {
        let wire = Wire {
            forms: vec![
                WireForm {
                    form: "d3d11".into(),
                    formats: vec![],
                    adapter: Some(Bytes(vec![1, 2, 3])),
                    render_node: None,
                },
                WireForm {
                    form: "cpu".into(),
                    formats: vec![],
                    adapter: None,
                    render_node: None,
                },
            ],
        };
        let bytes = Bytes(flotilla_cbor::to_vec(&wire, &LIMITS).unwrap());
        assert_eq!(Descriptor::decode(&bytes).unwrap(), Descriptor::default());
    }

    /// A descriptor with the given forms and formats, encoded as a newer
    /// producer might, with a key this build does not know.
    fn future_descriptor(forms: &[(&str, &[&str], Option<u64>)]) -> Bytes {
        #[derive(Serialize)]
        struct Future<'a> {
            forms: Vec<FutureForm<'a>>,
            later: u32,
        }
        #[derive(Serialize)]
        struct FutureForm<'a> {
            form: &'a str,
            formats: &'a [&'a str],
            render_node: Option<u64>,
            latency: u32,
        }
        let future = Future {
            forms: forms
                .iter()
                .map(|(form, formats, render_node)| FutureForm {
                    form,
                    formats,
                    render_node: *render_node,
                    latency: 1,
                })
                .collect(),
            later: 2,
        };
        Bytes(flotilla_cbor::to_vec(&future, &LIMITS).unwrap())
    }
}
