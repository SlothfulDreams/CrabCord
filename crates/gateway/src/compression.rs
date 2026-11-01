//! `zstd-stream` transport compression: one decompression context lives for
//! the whole connection and every binary frame is one complete payload.

use zstd::stream::raw::{Decoder, InBuffer, Operation, OutBuffer};

pub(crate) struct ZstdStream {
    decoder: Decoder<'static>,
    chunk: Vec<u8>,
}

impl ZstdStream {
    pub(crate) fn new() -> std::io::Result<Self> {
        Ok(Self {
            decoder: Decoder::new()?,
            chunk: vec![0; 64 * 1024],
        })
    }

    pub(crate) fn decompress(&mut self, input: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(input.len() * 4);
        let mut input = InBuffer::around(input);
        loop {
            let mut output = OutBuffer::around(&mut self.chunk[..]);
            self.decoder.run(&mut input, &mut output)?;
            let written = output.pos();
            out.extend_from_slice(&self.chunk[..written]);
            // Done once all input is consumed and the decoder had spare room,
            // meaning nothing is left buffered internally.
            if input.pos() == input.src.len() && written < self.chunk.len() {
                return Ok(out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zstd::stream::raw::Encoder;

    /// Compresses each message with a flush (not end of frame), the way the
    /// gateway does, sharing one context across messages.
    fn encode_stream(messages: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut encoder = Encoder::new(3).unwrap();
        messages
            .iter()
            .map(|message| {
                let mut buffer = vec![0u8; 1 << 20];
                let mut out = OutBuffer::around(&mut buffer[..]);
                let mut input = InBuffer::around(message);
                encoder.run(&mut input, &mut out).unwrap();
                encoder.flush(&mut out).unwrap();
                let len = out.pos();
                buffer.truncate(len);
                buffer
            })
            .collect()
    }

    #[test]
    fn decompresses_shared_context() {
        let big = "x".repeat(300_000);
        let messages: [&[u8]; 3] = [b"{\"op\":10}", big.as_bytes(), b"{\"op\":11}"];
        let frames = encode_stream(&messages);
        let mut stream = ZstdStream::new().unwrap();
        for (frame, expected) in frames.iter().zip(messages) {
            assert_eq!(stream.decompress(frame).unwrap(), expected);
        }
    }
}
