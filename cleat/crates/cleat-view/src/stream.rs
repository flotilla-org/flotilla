use cleat_protocol::{
    compact::ShownReader,
    image_delivery::{ImageReceiver, RenderBundle},
    message::DaemonMessage,
    packet::RenderPacket,
};

/// The messages in one attachment's bytes, for a host that carries bytes: a
/// recording's, say. One with a `cleat-client` has frames already.
#[derive(Debug, Default)]
pub(crate) struct Stream {
    buffer: Vec<u8>,
    reader: ShownReader,
    images: ImageReceiver,
}

impl Stream {
    /// Take bytes, cut anywhere. After an error the stream cannot go on.
    pub fn receive(&mut self, bytes: &[u8], mut show: impl FnMut(RenderBundle)) -> Result<(), String> {
        self.buffer.extend_from_slice(bytes);
        while let Some(message) = self.reader.take(&mut self.buffer)? {
            match message {
                DaemonMessage::Image { chunk, .. } => self.images.chunk(chunk)?,
                DaemonMessage::Render { packet, .. } | DaemonMessage::ViewRender { packet, .. } => show(self.bundle(packet)?),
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
