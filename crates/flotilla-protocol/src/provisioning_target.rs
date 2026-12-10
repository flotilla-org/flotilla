use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::HostName;

/// Where a checkout (or other provisioning action) should be created: a host, written `@host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProvisioningTarget {
    /// A bare host with no environment layer.
    Host { host: HostName },
}

impl ProvisioningTarget {
    /// The host on which this target lives.
    pub fn host(&self) -> &HostName {
        match self {
            Self::Host { host } => host,
        }
    }
}

impl fmt::Display for ProvisioningTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host { host } => write!(f, "@{host}"),
        }
    }
}

impl FromStr for ProvisioningTarget {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let rest = s.strip_prefix('@').ok_or_else(|| format!("invalid ProvisioningTarget: expected '@host', got '{s}'"))?;
        let host = rest.trim();
        if host.is_empty() {
            return Err(format!("invalid ProvisioningTarget: host name cannot be empty in '{s}'"));
        }
        Ok(Self::Host { host: HostName::new(host) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::assert_roundtrip;

    // --- Display ---

    #[test]
    fn display_host() {
        let t = ProvisioningTarget::Host { host: HostName::new("myhost") };
        assert_eq!(t.to_string(), "@myhost");
    }

    #[test]
    fn parse_host() {
        let t: ProvisioningTarget = "@myhost".parse().expect("parse @myhost");
        assert_eq!(t, ProvisioningTarget::Host { host: HostName::new("myhost") });
    }

    #[test]
    fn roundtrip_host() {
        let t = ProvisioningTarget::Host { host: HostName::new("box") };
        let s = t.to_string();
        let back: ProvisioningTarget = s.parse().expect("roundtrip host");
        assert_eq!(t, back);
    }

    #[test]
    fn serde_roundtrip_host() {
        let t = ProvisioningTarget::Host { host: HostName::new("box") };
        assert_roundtrip(&t);
    }

    #[test]
    fn host_accessor_host_variant() {
        let t = ProvisioningTarget::Host { host: HostName::new("myhost") };
        assert_eq!(t.host(), &HostName::new("myhost"));
    }

    #[test]
    fn parse_error_no_prefix() {
        let result: Result<ProvisioningTarget, _> = "myhost".parse();
        assert!(result.is_err());
    }

    #[test]
    fn parse_error_at_only() {
        let result: Result<ProvisioningTarget, _> = "@".parse();
        assert!(result.is_err());
    }

    #[test]
    fn parse_error_whitespace_only_host() {
        assert!("@ ".parse::<ProvisioningTarget>().is_err());
        assert!("@  \t".parse::<ProvisioningTarget>().is_err());
    }
}
