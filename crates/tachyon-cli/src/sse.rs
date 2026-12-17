/// A single parsed Server-Sent Events (SSE) frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub id: Option<String>,
    pub data: String,
}

/// Incremental, chunk-safe SSE parser supporting `\n`, `\r\n`, and multi-line `data:` fields.
#[derive(Debug, Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    event: Option<String>,
    id: Option<String>,
    data_lines: Vec<String>,
}

impl SseParser {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed raw bytes from the HTTP response body and return all complete SSE events.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();

        while let Some(newline_pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let mut raw_line: Vec<u8> = self.buffer.drain(..=newline_pos).collect();
            // Strip trailing '\n' and optional '\r'.
            if raw_line.last() == Some(&b'\n') {
                raw_line.pop();
            }
            if raw_line.last() == Some(&b'\r') {
                raw_line.pop();
            }

            let line = String::from_utf8_lossy(&raw_line);
            if let Some(event) = self.process_line(&line) {
                events.push(event);
            }
        }

        events
    }

    /// Flush any remaining buffered line/event when the stream reaches EOF.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let mut events = Vec::new();
        if !self.buffer.is_empty() {
            let mut raw_line = std::mem::take(&mut self.buffer);
            if raw_line.last() == Some(&b'\r') {
                raw_line.pop();
            }
            let line = String::from_utf8_lossy(&raw_line);
            if let Some(event) = self.process_line(&line) {
                events.push(event);
            }
        }
        if let Some(event) = self.dispatch_event() {
            events.push(event);
        }
        events
    }

    fn process_line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            return self.dispatch_event();
        }
        // Comment / keep-alive line (`:keep-alive`).
        if line.starts_with(':') {
            return None;
        }

        let (field, raw_value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };

        match field {
            "event" => self.event = Some(raw_value.to_owned()),
            "id" => {
                if !raw_value.contains('\0') {
                    self.id = Some(raw_value.to_owned());
                }
            }
            "data" => self.data_lines.push(raw_value.to_owned()),
            _ => {}
        }

        None
    }

    fn dispatch_event(&mut self) -> Option<SseEvent> {
        if self.data_lines.is_empty() {
            self.event = None;
            return None;
        }
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        Some(SseEvent {
            event: self.event.take(),
            id: self.id.clone(),
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_chunks_keep_alives_and_complete_events() {
        let mut parser = SseParser::new();

        let part1 = b":keep-alive\n\nevent: lo";
        let part2 = b"g\nid: 7\ndata: {\"seq\":7}\r\n\r\nevent: complete\nid: 7\ndata: {\"last_seq\":7}\n\n";

        assert!(parser.push(part1).is_empty());
        let events = parser.push(part2);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0],
            SseEvent {
                event: Some("log".to_owned()),
                id: Some("7".to_owned()),
                data: "{\"seq\":7}".to_owned(),
            }
        );
        assert_eq!(
            events[1],
            SseEvent {
                event: Some("complete".to_owned()),
                id: Some("7".to_owned()),
                data: "{\"last_seq\":7}".to_owned(),
            }
        );
    }

    #[test]
    fn joins_multiline_data_fields() {
        let mut parser = SseParser::new();
        let events = parser.push(b"data: line1\ndata: line2\n\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, "line1\nline2");
    }
}
