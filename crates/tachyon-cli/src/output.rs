use std::io::Write;

use serde::Serialize;

use crate::error::CliError;

/// Output formatting mode derived from `--json`, TTY detection, and `NO_COLOR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputStyle {
    pub json: bool,
    pub color: bool,
}

impl OutputStyle {
    #[must_use]
    pub const fn new(json: bool, stdout_is_tty: bool, no_color: bool) -> Self {
        Self {
            json,
            color: !json && stdout_is_tty && !no_color,
        }
    }

    #[must_use]
    pub fn bold(&self, text: &str) -> String {
        if self.color {
            format!("\x1b[1m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    #[must_use]
    pub fn dim(&self, text: &str) -> String {
        if self.color {
            format!("\x1b[2m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    #[must_use]
    pub fn tone(&self, text: &str, tone: Tone) -> String {
        if !self.color {
            return text.to_owned();
        }
        let code = match tone {
            Tone::Green => "32",
            Tone::Red => "31",
            Tone::Yellow => "33",
            Tone::Cyan => "36",
            Tone::Dim => "2",
        };
        format!("\x1b[{code}m{text}\x1b[0m")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Green,
    Red,
    Yellow,
    Cyan,
    Dim,
}

/// Write a single JSON document (or one JSON Line) to `out`.
pub fn write_json<T: Serialize + ?Sized>(out: &mut impl Write, value: &T) -> Result<(), CliError> {
    writeln!(out, "{}", serde_json::to_string(value)?)?;
    Ok(())
}

/// Render a clean, ANSI-safe fixed-width table to `out`.
pub fn write_table(
    out: &mut impl Write,
    style: OutputStyle,
    headers: &[&str],
    rows: &[Vec<String>],
) -> Result<(), CliError> {
    if headers.is_empty() {
        return Ok(());
    }

    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (idx, cell) in row.iter().enumerate() {
            if let Some(width) = widths.get_mut(idx) {
                *width = (*width).max(cell.chars().count());
            }
        }
    }

    let mut header_line = String::new();
    for (idx, header) in headers.iter().enumerate() {
        if idx > 0 {
            header_line.push_str("  ");
        }
        let width = widths.get(idx).copied().unwrap_or(0);
        if idx + 1 == headers.len() {
            header_line.push_str(header);
        } else {
            header_line.push_str(&format!("{header:<width$}"));
        }
    }
    writeln!(out, "{}", style.bold(&header_line))?;

    for row in rows {
        let mut line = String::new();
        for (idx, cell) in row.iter().enumerate() {
            if idx > 0 {
                line.push_str("  ");
            }
            let width = widths.get(idx).copied().unwrap_or(0);
            if idx + 1 == row.len() {
                line.push_str(cell);
            } else {
                line.push_str(&format!("{cell:<width$}"));
            }
        }
        writeln!(out, "{line}")?;
    }

    Ok(())
}

/// Format a byte count into human-readable binary units.
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;

    let value = bytes as f64;
    if value >= TIB {
        format!("{:.1} TiB", value / TIB)
    } else if value >= GIB {
        format!("{:.1} GiB", value / GIB)
    } else if value >= MIB {
        format!("{:.1} MiB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format milliseconds into a concise human duration string.
#[must_use]
pub fn format_duration_ms(ms: i64) -> String {
    if ms < 0 {
        return "-".to_owned();
    }
    let total_secs = ms / 1000;
    let rem_ms = ms % 1000;
    if total_secs < 60 {
        if total_secs == 0 {
            format!("{ms}ms")
        } else {
            format!("{total_secs}.{:01}s", rem_ms / 100)
        }
    } else {
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        format!("{mins}m {secs}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_style_disables_color_for_json_pipe_or_no_color() {
        assert!(!OutputStyle::new(true, true, false).color);
        assert!(!OutputStyle::new(false, false, false).color);
        assert!(!OutputStyle::new(false, true, true).color);
        assert!(OutputStyle::new(false, true, false).color);
    }

    #[test]
    fn table_emits_zero_ansi_when_color_disabled() {
        let mut buf = Vec::new();
        let style = OutputStyle::new(false, false, false);
        write_table(
            &mut buf,
            style,
            &["ID", "NAME"],
            &[
                vec!["1".to_owned(), "acme/tachyon".to_owned()],
                vec!["20".to_owned(), "acme/api".to_owned()],
            ],
        )
        .unwrap();

        let text = String::from_utf8(buf).unwrap();
        assert!(!text.contains('\x1b'));
        assert_eq!(text, "ID  NAME\n1   acme/tachyon\n20  acme/api\n");
    }
}
