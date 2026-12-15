use serde::{Deserialize, Serialize};

use crate::wire::Hello;

/// The bridge checks the coordinator's grant token on both halves of the link.
#[derive(Deserialize, Serialize)]
pub(crate) struct BridgeHello {
    #[serde(flatten)]
    pub(crate) link: Hello,
    #[serde(default)]
    pub(crate) token: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{self, Kind, Role};

    #[test]
    fn bridge_hello_keeps_the_export_token_on_the_wire() {
        let hello = BridgeHello {
            link: Hello {
                role: Role::Egress,
                protocol_version: wire::VERSION,
                capabilities: Default::default(),
                chroma_policy: Default::default(),
                input: false,
            },
            token: "test grant".to_owned(),
        };
        let message = wire::json_message(Kind::Hello, 0, &hello).unwrap();

        // The grant travels with the link hello at the top level so both halves can validate it.
        let payload: serde_json::Value = wire::json_body(&message).unwrap();
        assert_eq!(payload["token"], "test grant");
        assert_eq!(wire::json_body::<Hello>(&message).unwrap(), hello.link);
        let decoded: BridgeHello = wire::json_body(&message).unwrap();
        assert_eq!(decoded.token, hello.token);
        assert_eq!(decoded.link, hello.link);
    }
}
