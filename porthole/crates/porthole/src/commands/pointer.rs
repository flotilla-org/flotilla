use porthole_core::input::{ClickButton, CoordUnits, Modifier, PressAction};
use porthole_protocol::input::{PointerButtonRequest, PointerButtonResponse, PointerMoveRequest, PointerMoveResponse};

use crate::client::{ClientError, DaemonClient};

pub async fn run_move(
    client: &DaemonClient,
    surface_id: String,
    x: f64,
    y: f64,
    units: CoordUnits,
    session: Option<String>,
) -> Result<(), ClientError> {
    let req = PointerMoveRequest { x, y, units, session };
    let res: PointerMoveResponse = client.post_json(&format!("/surfaces/{surface_id}/pointer/move"), &req).await?;
    println!("pointer moved on surface {}", res.surface_id);
    Ok(())
}

pub struct ButtonArgs {
    pub surface_id: String,
    pub x: f64,
    pub y: f64,
    pub button: ClickButton,
    pub action: PressAction,
    pub modifiers: Vec<Modifier>,
    pub units: CoordUnits,
    pub session: Option<String>,
}

pub async fn run_button(client: &DaemonClient, args: ButtonArgs) -> Result<(), ClientError> {
    let req = PointerButtonRequest {
        x: args.x,
        y: args.y,
        button: args.button,
        action: args.action,
        modifiers: args.modifiers,
        units: args.units,
        session: args.session,
    };
    let res: PointerButtonResponse = client
        .post_json(&format!("/surfaces/{}/pointer/button", args.surface_id), &req)
        .await?;
    let verb = if args.action == PressAction::Up { "released" } else { "pressed" };
    println!("{verb} {:?} at ({}, {}) on surface {}", args.button, args.x, args.y, res.surface_id);
    Ok(())
}
