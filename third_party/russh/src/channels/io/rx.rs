use std::borrow::BorrowMut;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use tokio::io::AsyncRead;

use super::{ChannelMsg, ChannelReadHalf};

#[derive(Debug)]
pub struct ChannelRx<R> {
    channel: R,
    buffer: Option<(ChannelMsg, usize)>,

    ext: Option<u32>,
}

#[cfg(test)]
mod review_tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn review_empty_channel_messages_are_not_eof() {
        for ext in [None, Some(1)] {
            let (tx, receiver) = tokio::sync::mpsc::channel(10);
            let mut reader = ChannelRx::new(ChannelReadHalf { receiver }, ext);
            for bytes in [b"".as_slice(), b"", b"after-empty"] {
                let data = bytes.to_vec().into();
                let message = match ext {
                    None => ChannelMsg::Data { data },
                    Some(ext) => ChannelMsg::ExtendedData { data, ext },
                };
                tx.send(message).await.unwrap();
            }
            tx.send(ChannelMsg::Eof).await.unwrap();
            let mut bytes = Vec::new();
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                reader.read_to_end(&mut bytes),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(bytes, b"after-empty");
        }
    }

    #[tokio::test]
    async fn review_zero_capacity_channel_read_does_not_consume_data() {
        let (tx, receiver) = tokio::sync::mpsc::channel(10);
        let mut reader = ChannelRx::new(ChannelReadHalf { receiver }, None);
        let mut empty = [];
        let mut buf = tokio::io::ReadBuf::new(&mut empty);
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert!(
            Pin::new(&mut reader)
                .poll_read(&mut cx, &mut buf)
                .is_ready()
        );
        tx.send(ChannelMsg::Data {
            data: b"kept".to_vec().into(),
        })
        .await
        .unwrap();
        drop(tx);
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"kept");
    }
}

impl<R> ChannelRx<R> {
    pub fn new(channel: R, ext: Option<u32>) -> Self {
        Self {
            channel,
            buffer: None,
            ext,
        }
    }
}

impl<R> AsyncRead for ChannelRx<R>
where
    R: BorrowMut<ChannelReadHalf> + Unpin,
{
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        loop {
            let (msg, mut idx) = match self.buffer.take() {
                Some(msg) => msg,
                None => match ready!(self.channel.borrow_mut().receiver.poll_recv(cx)) {
                    Some(msg) => (msg, 0),
                    None => return Poll::Ready(Ok(())),
                },
            };

            match (&msg, self.ext) {
                (ChannelMsg::Data { data }, None) => {
                    if data.is_empty() {
                        continue;
                    }
                    let readable = buf.remaining().min(data.len() - idx);

                    // Clamped to maximum `buf.remaining()` and `data.len() - idx` with `.min`
                    #[allow(clippy::indexing_slicing)]
                    buf.put_slice(&data[idx..idx + readable]);
                    idx += readable;

                    if idx != data.len() {
                        self.buffer = Some((msg, idx));
                    }

                    return Poll::Ready(Ok(()));
                }
                (ChannelMsg::ExtendedData { data, ext }, Some(target)) if *ext == target => {
                    if data.is_empty() {
                        continue;
                    }
                    let readable = buf.remaining().min(data.len() - idx);

                    // Clamped to maximum `buf.remaining()` and `data.len() - idx` with `.min`
                    #[allow(clippy::indexing_slicing)]
                    buf.put_slice(&data[idx..idx + readable]);
                    idx += readable;

                    if idx != data.len() {
                        self.buffer = Some((msg, idx));
                    }

                    return Poll::Ready(Ok(()));
                }
                (ChannelMsg::Eof, _) => {
                    self.channel.borrow_mut().receiver.close();

                    return Poll::Ready(Ok(()));
                }
                _ => continue,
            }
        }
    }
}
