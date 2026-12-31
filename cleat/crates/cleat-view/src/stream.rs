use cleat_protocol::{
    codec,
    image_delivery::{ImageReceiver, RenderBundle},
    message::DaemonMessage,
    packet::{PacketFrame, RenderPacket},
};

/// The frames in one attachment's bytes, for a host that carries bytes: a
/// recording's, say. One with a `cleat-client` has frames already.
#[derive(Debug, Default)]
pub(crate) struct Stream {
    buffer: Vec<u8>,
    images: ImageReceiver,
}

impl Stream {
    /// Take bytes, cut anywhere. After an error the stream cannot go on.
    pub fn receive(&mut self, bytes: &[u8], mut show: impl FnMut(RenderBundle)) -> Result<(), String> {
        self.buffer.extend_from_slice(bytes);
        while let Some(frame) = PacketFrame::read_from_buffer(&mut self.buffer).map_err(|err| err.to_string())? {
            match codec::decode(frame).map_err(|invalid| invalid.reason)? {
                Some(DaemonMessage::Image { chunk, .. }) => self.images.chunk(chunk)?,
                Some(DaemonMessage::Render { packet, .. } | DaemonMessage::ViewRender { packet, .. }) => show(self.bundle(packet)?),
                _ => {}
            }
        }
        Ok(())
    }

    fn bundle(&mut self, packet: RenderPacket) -> Result<RenderBundle, String> {
        let images = self.images.commit(&packet.update.image_resources)?;
        Ok(RenderBundle { packet, images })
    }
}
