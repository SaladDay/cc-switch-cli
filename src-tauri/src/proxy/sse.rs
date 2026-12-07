use std::io;

pub(crate) const MAX_SSE_EVENT_BYTES: usize = 64 * 1024 * 1024;

#[inline]
pub(crate) fn strip_sse_field<'a>(line: &'a str, field: &str) -> Option<&'a str> {
    let value = line.strip_prefix(field)?.strip_prefix(':')?;
    Some(value.strip_prefix(' ').unwrap_or(value))
}

/// Split an SSE event block into lines per WHATWG SSE line endings (`\r\n`, `\n`, or bare `\r`).
pub(crate) fn split_sse_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                lines.push(&text[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                lines.push(&text[start..i]);
                i += 1;
                if i < bytes.len() && bytes[i] == b'\n' {
                    i += 1;
                }
                start = i;
            }
            _ => i += 1,
        }
    }
    lines.push(&text[start..]);
    lines
}

#[inline]
fn find_sse_block_from(buffer: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = buffer.as_bytes();
    let mut offset = from;
    while let Some(pos) = buffer[offset..].find(['\n', '\r']) {
        let start = offset + pos;
        let (first_end, first_was_bare_cr) = if bytes[start] == b'\n' {
            (start + 1, false)
        } else {
            let &next_byte = bytes.get(start + 1)?;
            if next_byte == b'\n' {
                (start + 2, false)
            } else {
                (start + 1, true)
            }
        };

        let &second = bytes.get(first_end)?;
        if second == b'\n' {
            return Some((start, first_end + 1));
        }
        if second == b'\r' {
            if bytes.get(first_end + 1) == Some(&b'\n') {
                return Some((start, first_end + 2));
            }
            if first_was_bare_cr {
                return Some((start, first_end + 1));
            }
            if first_end + 1 == bytes.len() {
                return None;
            }
            return Some((start, first_end + 1));
        }

        offset = first_end;
    }
    None
}

#[inline]
fn sse_resume_point(pending: &str) -> usize {
    let mut at = pending.len().saturating_sub(3);
    while !pending.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkipDelimiterState {
    Normal,
    AfterCr,
    AfterLf,
    AfterLfCr,
}

impl SkipDelimiterState {
    fn from_pending(text: &str, utf8_remainder: &[u8]) -> Self {
        if !utf8_remainder.is_empty() {
            return Self::Normal;
        }
        let bytes = text.as_bytes();
        if bytes.ends_with(b"\n") {
            Self::AfterLf
        } else if bytes.ends_with(b"\n\r") {
            Self::AfterLfCr
        } else if bytes.ends_with(b"\r") {
            Self::AfterCr
        } else {
            Self::Normal
        }
    }

    fn advance_until_delimiter(&mut self, bytes: &[u8]) -> Option<usize> {
        for (idx, &byte) in bytes.iter().enumerate() {
            match (*self, byte) {
                (Self::AfterLf | Self::AfterLfCr, b'\n') => return Some(idx + 1),
                (Self::AfterCr, b'\r') => return Some(idx + 1),
                (Self::AfterCr, b'\n') => *self = Self::AfterLf,
                (Self::AfterLf, b'\r') => *self = Self::AfterLfCr,
                (Self::AfterLfCr, _) => return Some(idx),
                (_, b'\n') => *self = Self::AfterLf,
                (_, b'\r') => *self = Self::AfterCr,
                _ => *self = Self::Normal,
            }
        }
        None
    }
}

#[derive(Clone, Default)]
pub(crate) struct SseBuffer {
    text: String,
    utf8_remainder: Vec<u8>,
    consumed: usize,
    scan_from: usize,
    current_event_start: usize,
    max_pending_bytes: Option<usize>,
    skip_delimiter_state: Option<SkipDelimiterState>,
    dropped_oversized_events: usize,
}

impl SseBuffer {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_max_pending_bytes(max_pending_bytes: usize) -> Self {
        Self {
            max_pending_bytes: Some(max_pending_bytes),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn dropped_oversized_events(&self) -> usize {
        self.dropped_oversized_events
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> &str {
        &self.text[self.consumed..]
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) {
        if let Some(limit) = self.max_pending_bytes {
            let _ = self.push_bounded_bytes::<false>(bytes, limit);
        } else if !bytes.is_empty() {
            self.maybe_compact();
            append_utf8_safe(&mut self.text, &mut self.utf8_remainder, bytes);
        }
    }

    pub(crate) fn try_push_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.push_bounded_bytes::<true>(bytes, self.max_event_bytes())
    }

    #[cfg(test)]
    pub(crate) fn push_str(&mut self, mut text: &str) {
        if text.is_empty() {
            return;
        }
        self.maybe_compact();
        let Some(max_pending_bytes) = self.max_pending_bytes else {
            self.text.push_str(text);
            return;
        };

        while !text.is_empty() {
            if let Some(mut state) = self.skip_delimiter_state {
                match state.advance_until_delimiter(text.as_bytes()) {
                    Some(next_offset) => {
                        self.skip_delimiter_state = None;
                        text = &text[next_offset..];
                        continue;
                    }
                    None => {
                        self.skip_delimiter_state = Some(state);
                        return;
                    }
                }
            }

            let mut state = SkipDelimiterState::from_pending(
                &self.text[self.current_event_start..],
                &self.utf8_remainder,
            );
            match state.advance_until_delimiter(text.as_bytes()) {
                Some(next_offset) => {
                    if self.event_would_overflow(next_offset, max_pending_bytes) {
                        self.discard_current_event();
                    } else {
                        self.text.push_str(&text[..next_offset]);
                        self.current_event_start = self.text.len();
                    }
                    text = &text[next_offset..];
                }
                None => {
                    if self.event_would_overflow(text.len(), max_pending_bytes) {
                        self.discard_current_event();
                        self.skip_delimiter_state = Some(state);
                    } else {
                        self.text.push_str(text);
                    }
                    return;
                }
            }
        }
    }

    pub(crate) fn next_block(&mut self) -> Option<&str> {
        let search_from = self.scan_from.max(self.consumed);
        match find_sse_block_from(&self.text, search_from) {
            Some((block_end, next_start)) => {
                let start = self.consumed;
                self.consumed = next_start;
                self.scan_from = next_start;
                self.current_event_start = self.current_event_start.max(next_start);
                Some(&self.text[start..block_end])
            }
            None => {
                self.scan_from = self.consumed + sse_resume_point(&self.text[self.consumed..]);
                None
            }
        }
    }

    pub(crate) fn take_tail(&mut self) -> String {
        self.force_compact();
        if !self.utf8_remainder.is_empty() {
            let remainder = std::mem::take(&mut self.utf8_remainder);
            self.text.push_str(&String::from_utf8_lossy(&remainder));
        }
        self.scan_from = 0;
        self.current_event_start = 0;
        std::mem::take(&mut self.text)
    }

    pub(crate) fn take_pending_bytes(&mut self) -> Vec<u8> {
        self.force_compact();
        let mut out = std::mem::take(&mut self.text).into_bytes();
        if !self.utf8_remainder.is_empty() {
            out.extend_from_slice(&self.utf8_remainder);
            self.utf8_remainder.clear();
        }
        self.scan_from = 0;
        self.current_event_start = 0;
        self.skip_delimiter_state = None;
        out
    }

    fn max_event_bytes(&self) -> usize {
        self.max_pending_bytes.unwrap_or(MAX_SSE_EVENT_BYTES)
    }

    fn push_bounded_bytes<const FAIL: bool>(
        &mut self,
        mut bytes: &[u8],
        max_pending_bytes: usize,
    ) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.maybe_compact();

        while !bytes.is_empty() {
            if let Some(mut state) = self.skip_delimiter_state.filter(|_| !FAIL) {
                match state.advance_until_delimiter(bytes) {
                    Some(next_offset) => {
                        self.skip_delimiter_state = None;
                        bytes = &bytes[next_offset..];
                        continue;
                    }
                    None => {
                        self.skip_delimiter_state = Some(state);
                        return Ok(());
                    }
                }
            }

            let mut state = SkipDelimiterState::from_pending(
                &self.text[self.current_event_start..],
                &self.utf8_remainder,
            );
            match state.advance_until_delimiter(bytes) {
                Some(next_offset) => {
                    if self.event_would_overflow(next_offset, max_pending_bytes) {
                        if FAIL {
                            return Err(oversized_event(max_pending_bytes));
                        }
                        self.discard_current_event();
                    } else {
                        append_utf8_safe(
                            &mut self.text,
                            &mut self.utf8_remainder,
                            &bytes[..next_offset],
                        );
                        self.current_event_start = self.text.len();
                    }
                    bytes = &bytes[next_offset..];
                }
                None => {
                    if self.event_would_overflow(bytes.len(), max_pending_bytes) {
                        if FAIL {
                            return Err(oversized_event(max_pending_bytes));
                        }
                        self.discard_current_event();
                        self.skip_delimiter_state = Some(state);
                    } else {
                        append_utf8_safe(&mut self.text, &mut self.utf8_remainder, bytes);
                    }
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn event_would_overflow(&self, incoming_len: usize, max_pending_bytes: usize) -> bool {
        self.text
            .len()
            .saturating_sub(self.current_event_start)
            .saturating_add(self.utf8_remainder.len())
            .saturating_add(incoming_len)
            > max_pending_bytes
    }

    fn discard_current_event(&mut self) {
        self.dropped_oversized_events += 1;
        self.text.truncate(self.current_event_start);
        self.text.shrink_to_fit();
        self.utf8_remainder.clear();
        self.scan_from = self.scan_from.min(self.current_event_start);
    }

    fn maybe_compact(&mut self) {
        if self.consumed == self.text.len() {
            self.text.clear();
            self.scan_from = 0;
            self.current_event_start = 0;
            self.consumed = 0;
        } else if self.consumed >= 4096 && self.consumed * 2 >= self.text.len() {
            self.force_compact();
        }
    }

    fn force_compact(&mut self) {
        if self.consumed > 0 {
            self.text.drain(..self.consumed);
            self.scan_from -= self.consumed;
            self.current_event_start = self.current_event_start.saturating_sub(self.consumed);
            self.consumed = 0;
        }
    }
}

fn oversized_event(limit: usize) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Upstream SSE event exceeds {limit} bytes"),
    )
}

#[inline]
pub(crate) fn find_sse_double_newline(input: &str) -> Option<(usize, usize)> {
    let bytes = input.as_bytes();
    let mut offset = 0;
    while let Some(rel) = input[offset..].find('\n') {
        let lf = offset + rel;
        if lf >= 1
            && bytes[lf - 1] == b'\r'
            && bytes.get(lf + 1) == Some(&b'\r')
            && bytes.get(lf + 2) == Some(&b'\n')
        {
            return Some((lf - 1, 4));
        }
        if bytes.get(lf + 1) == Some(&b'\n') {
            return Some((lf, 2));
        }
        offset = lf + 1;
    }
    None
}

pub(crate) struct SseBlockIter<'a> {
    rest: &'a str,
}

impl<'a> SseBlockIter<'a> {
    #[inline]
    pub(crate) fn remainder(&self) -> &'a str {
        self.rest
    }
}

impl<'a> Iterator for SseBlockIter<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (pos, len) = find_sse_double_newline(self.rest)?;
        let block = &self.rest[..pos];
        self.rest = &self.rest[pos + len..];
        Some(block)
    }
}

#[inline]
pub(crate) fn iter_sse_blocks(input: &str) -> SseBlockIter<'_> {
    SseBlockIter { rest: input }
}

#[inline]
pub(crate) fn next_sse_block_range(
    buffer: &str,
    consumed: &mut usize,
) -> Option<std::ops::Range<usize>> {
    let start = *consumed;
    let (pos, len) = find_sse_double_newline(&buffer[start..])?;
    let end = start + pos;
    *consumed = end + len;
    Some(start..end)
}

#[inline]
pub(crate) fn compact_sse_string(buffer: &mut String, consumed: &mut usize) {
    if *consumed == 0 {
        return;
    }
    if *consumed >= buffer.len() {
        buffer.clear();
        *consumed = 0;
    } else if *consumed >= 4096 && *consumed * 2 >= buffer.len() {
        buffer.drain(..*consumed);
        *consumed = 0;
    }
}

#[cfg_attr(not(test), allow(dead_code))]
#[inline]
pub(crate) fn take_sse_block(buffer: &mut String) -> Option<String> {
    let (pos, len) = find_sse_double_newline(buffer)?;
    let block = buffer[..pos].to_string();
    buffer.drain(..pos + len);
    Some(block)
}

pub(crate) fn append_utf8_safe(buffer: &mut String, remainder: &mut Vec<u8>, new_bytes: &[u8]) {
    let (owned, bytes): (Option<Vec<u8>>, &[u8]) = if remainder.is_empty() {
        (None, new_bytes)
    } else if remainder.len() > 3 {
        buffer.push_str(&String::from_utf8_lossy(remainder));
        remainder.clear();
        (None, new_bytes)
    } else {
        let mut combined = std::mem::take(remainder);
        combined.extend_from_slice(new_bytes);
        (Some(combined), &[])
    };
    let input = owned.as_deref().unwrap_or(bytes);

    let mut pos = 0;
    loop {
        match std::str::from_utf8(&input[pos..]) {
            Ok(valid) => {
                buffer.push_str(valid);
                return;
            }
            Err(error) => {
                let valid_up_to = pos + error.valid_up_to();
                let valid_slice = &input[pos..valid_up_to];
                match std::str::from_utf8(valid_slice) {
                    Ok(valid) => buffer.push_str(valid),
                    Err(_) => buffer.push_str(&String::from_utf8_lossy(valid_slice)),
                }

                if let Some(invalid_len) = error.error_len() {
                    buffer.push('\u{FFFD}');
                    pos = valid_up_to + invalid_len;
                } else {
                    *remainder = input[valid_up_to..].to_vec();
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_sse_field_accepts_optional_space() {
        assert_eq!(
            strip_sse_field("data: {\"ok\":true}", "data"),
            Some("{\"ok\":true}")
        );
        assert_eq!(
            strip_sse_field("data:{\"ok\":true}", "data"),
            Some("{\"ok\":true}")
        );
        assert_eq!(strip_sse_field("event: done", "event"), Some("done"));
        assert_eq!(strip_sse_field("id:1", "data"), None);
    }

    #[test]
    fn take_sse_block_supports_lf_and_crlf() {
        let mut lf = "data: {\"ok\":true}\n\nrest".to_string();
        assert_eq!(
            take_sse_block(&mut lf),
            Some("data: {\"ok\":true}".to_string())
        );
        assert_eq!(lf, "rest");

        let mut crlf = "data: {\"ok\":true}\r\n\r\nrest".to_string();
        assert_eq!(
            take_sse_block(&mut crlf),
            Some("data: {\"ok\":true}".to_string())
        );
        assert_eq!(crlf, "rest");
    }

    #[test]
    fn append_utf8_safe_preserves_split_multibyte_characters() {
        let bytes = "你好".as_bytes();
        let mut buffer = String::new();
        let mut remainder = Vec::new();

        append_utf8_safe(&mut buffer, &mut remainder, &bytes[..2]);
        assert_eq!(buffer, "");
        assert_eq!(remainder, bytes[..2]);

        append_utf8_safe(&mut buffer, &mut remainder, &bytes[2..]);
        assert_eq!(buffer, "你好");
        assert!(remainder.is_empty());
    }

    fn drain_blocks(sse: &mut SseBuffer) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(block) = sse.next_block() {
            out.push(block.to_string());
        }
        out
    }

    #[test]
    fn sse_buffer_supports_lf_crlf_and_bare_cr() {
        for input in [
            "data: {\"ok\":true}\n\nrest",
            "data: {\"ok\":true}\r\n\r\nrest",
            "data: {\"ok\":true}\r\rrest",
        ] {
            let mut sse = SseBuffer::new();
            sse.push_str(input);
            assert_eq!(drain_blocks(&mut sse), ["data: {\"ok\":true}"]);
            assert_eq!(sse.take_tail(), "rest");
        }
    }

    #[test]
    fn sse_buffer_emits_bare_cr_event_immediately_without_waiting_for_eof() {
        let mut sse = SseBuffer::with_max_pending_bytes(64 * 1024);
        let event = "event: message_start\rdata: {\"type\":\"message_start\",\"message\":{\"model\":\"upstream\"}}\r\r";
        sse.try_push_bytes(event.as_bytes()).unwrap();
        assert_eq!(
            sse.next_block(),
            Some("event: message_start\rdata: {\"type\":\"message_start\",\"message\":{\"model\":\"upstream\"}}")
        );
        assert!(sse.next_block().is_none());
        assert!(sse.pending().is_empty());

        let mut split_sse = SseBuffer::new();
        split_sse.push_bytes(b"data: first\r");
        assert!(split_sse.next_block().is_none());
        split_sse.push_bytes(b"\rdata: second\r\r");
        assert_eq!(
            drain_blocks(&mut split_sse),
            ["data: first", "data: second"]
        );
    }

    #[test]
    fn sse_buffer_take_pending_bytes_preserves_raw_utf8_remainder() {
        let mut sse = SseBuffer::new();
        let full = "data: first\n\ndata: {\"text\":\"中文\"}\n\n";
        let zhong_start = full.find('中').unwrap();
        let split_at = zhong_start + 1;

        sse.push_bytes(&full.as_bytes()[..split_at]);
        assert_eq!(sse.next_block(), Some("data: first"));

        let pending = sse.take_pending_bytes();
        assert!(sse.pending().is_empty());
        assert!(sse.take_pending_bytes().is_empty());

        let mut reconstructed = pending;
        reconstructed.extend_from_slice(&full.as_bytes()[split_at..]);
        assert_eq!(
            String::from_utf8(reconstructed).expect("valid utf8 after reassembly"),
            "data: {\"text\":\"中文\"}\n\n"
        );
    }

    #[test]
    fn bounded_sse_buffer_skips_oversized_event_and_resumes_at_next_delimiter() {
        let mut sse = SseBuffer::with_max_pending_bytes(64);
        sse.push_bytes(b"data: ok\n\n");
        assert_eq!(drain_blocks(&mut sse), ["data: ok"]);
        assert_eq!(sse.dropped_oversized_events(), 0);

        sse.push_bytes(&[b'x'; 40]);
        assert_eq!(sse.dropped_oversized_events(), 0);
        sse.push_bytes(&[b'y'; 40]);

        assert_eq!(sse.dropped_oversized_events(), 1);
        assert!(sse.pending().is_empty());
        assert!(drain_blocks(&mut sse).is_empty());
        assert!(sse.take_tail().is_empty());

        sse.push_bytes(b"still oversized");
        assert!(drain_blocks(&mut sse).is_empty());
        assert_eq!(sse.dropped_oversized_events(), 1);

        sse.push_bytes(b"\n\ndata: after\n\n");
        assert_eq!(drain_blocks(&mut sse), ["data: after"]);

        sse.push_str("data: more\n\n");
        assert_eq!(drain_blocks(&mut sse), ["data: more"]);

        sse.push_bytes(b"data: tail");
        assert_eq!(sse.take_tail(), "data: tail");
    }

    #[test]
    fn strict_sse_limit_is_per_event_across_chunk_boundaries() {
        let input = "data: 中\r\n\r\ndata: second\n\n";
        assert!(input.len() > 14);
        for split in 0..=input.len() {
            let mut sse = SseBuffer::with_max_pending_bytes(14);
            let mut blocks = Vec::new();
            for chunk in [&input.as_bytes()[..split], &input.as_bytes()[split..]] {
                sse.try_push_bytes(chunk).unwrap();
                blocks.extend(drain_blocks(&mut sse));
            }
            assert_eq!(blocks, ["data: 中", "data: second"], "split {split}");
        }
    }
}
