use flotilla_protocol::Message;
use tokio::io::AsyncWrite;

pub(super) async fn write_message(writer: &mut (impl AsyncWrite + Unpin), msg: &Message) -> Result<(), ()> {
    flotilla_protocol::framing::write_message_line(writer, msg).await.map_err(|_| ())
}
