//! Deterministic unified diff generator (3 lines of context, zero external dependencies).

const CONTEXT_LINES: usize = 3;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum DiffOp<'a> {
    Equal(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

/// Render a standard unified diff between `old` and `new` for `rel_path`, or `None` if identical.
#[must_use]
pub fn unified_diff(rel_path: &str, old: &str, new: &str) -> Option<String> {
    if old == new {
        return None;
    }

    let old_lines = split_lines_preserving_empty(old);
    let new_lines = split_lines_preserving_empty(new);
    let ops = lcs_diff(&old_lines, &new_lines);
    let hunks = build_hunks(&ops, CONTEXT_LINES);
    if hunks.is_empty() {
        return None;
    }

    let mut out = String::new();
    out.push_str(&format!("--- a/{rel_path}\n"));
    out.push_str(&format!("+++ b/{rel_path}\n"));

    for hunk in hunks {
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            hunk.old_start, hunk.old_count, hunk.new_start, hunk.new_count
        ));
        for op in hunk.ops {
            match op {
                DiffOp::Equal(line) => {
                    out.push(' ');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Delete(line) => {
                    out.push('-');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Insert(line) => {
                    out.push('+');
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
    }

    Some(out)
}

fn split_lines_preserving_empty(input: &str) -> Vec<&str> {
    if input.is_empty() {
        return Vec::new();
    }
    input
        .split('\n')
        .enumerate()
        .filter_map(|(idx, line)| {
            let stripped = line.strip_suffix('\r').unwrap_or(line);
            if idx + 1 == input.split('\n').count() && stripped.is_empty() && input.ends_with('\n') {
                None
            } else {
                Some(stripped)
            }
        })
        .collect()
}

fn lcs_diff<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<DiffOp<'a>> {
    // Strip common prefix and suffix to keep the DP table tiny for workflow files.
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    while suffix < (old.len() - prefix)
        && suffix < (new.len() - prefix)
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];

    let rows = old_mid.len();
    let cols = new_mid.len();
    let mut table = vec![vec![0usize; cols + 1]; rows + 1];

    for i in (0..rows).rev() {
        for j in (0..cols).rev() {
            if old_mid[i] == new_mid[j] {
                table[i][j] = table[i + 1][j + 1] + 1;
            } else {
                table[i][j] = table[i + 1][j].max(table[i][j + 1]);
            }
        }
    }

    let mut ops = Vec::with_capacity(old.len() + new.len());
    for line in &old[..prefix] {
        ops.push(DiffOp::Equal(line));
    }

    let mut i = 0;
    let mut j = 0;
    while i < rows && j < cols {
        if old_mid[i] == new_mid[j] {
            ops.push(DiffOp::Equal(old_mid[i]));
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            ops.push(DiffOp::Delete(old_mid[i]));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(new_mid[j]));
            j += 1;
        }
    }
    while i < rows {
        ops.push(DiffOp::Delete(old_mid[i]));
        i += 1;
    }
    while j < cols {
        ops.push(DiffOp::Insert(new_mid[j]));
        j += 1;
    }

    for line in &old[old.len() - suffix..] {
        ops.push(DiffOp::Equal(line));
    }

    ops
}

struct Hunk<'a> {
    old_start: usize,
    old_count: usize,
    new_start: usize,
    new_count: usize,
    ops: Vec<DiffOp<'a>>,
}

fn build_hunks<'a>(ops: &[DiffOp<'a>], context: usize) -> Vec<Hunk<'a>> {
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Equal(_))).then_some(idx))
        .collect();

    if change_indices.is_empty() {
        return Vec::new();
    }

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(context);
        let end = (idx + context + 1).min(ops.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
            continue;
        }
        ranges.push((start, end));
    }

    let mut hunks = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let mut old_line = 1usize;
        let mut new_line = 1usize;
        for op in &ops[..start] {
            match op {
                DiffOp::Equal(_) => {
                    old_line += 1;
                    new_line += 1;
                }
                DiffOp::Delete(_) => old_line += 1,
                DiffOp::Insert(_) => new_line += 1,
            }
        }

        let mut old_count = 0usize;
        let mut new_count = 0usize;
        let mut hunk_ops = Vec::with_capacity(end - start);
        for &op in &ops[start..end] {
            match op {
                DiffOp::Equal(_) => {
                    old_count += 1;
                    new_count += 1;
                }
                DiffOp::Delete(_) => old_count += 1,
                DiffOp::Insert(_) => new_count += 1,
            }
            hunk_ops.push(op);
        }

        let old_start = if old_count == 0 {
            old_line.saturating_sub(1)
        } else {
            old_line
        };
        let new_start = if new_count == 0 {
            new_line.saturating_sub(1)
        } else {
            new_line
        };

        hunks.push(Hunk {
            old_start,
            old_count,
            new_start,
            new_count,
            ops: hunk_ops,
        });
    }

    hunks
}

#[cfg(test)]
mod tests {
    use super::unified_diff;

    #[test]
    fn emits_none_when_identical() {
        assert_eq!(unified_diff("a.yml", "foo\nbar\n", "foo\nbar\n"), None);
    }

    #[test]
    fn emits_standard_unified_diff_with_context() {
        let old = "name: CI\non: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo ok\n";
        let new = "name: CI\non: push\njobs:\n  build:\n    runs-on: [self-hosted, tachyon]\n    steps:\n      - run: echo ok\n";
        let diff = unified_diff(".github/workflows/ci.yml", old, new).expect("diff");
        assert_eq!(
            diff,
            "\
--- a/.github/workflows/ci.yml
+++ b/.github/workflows/ci.yml
@@ -2,6 +2,6 @@
 on: push
 jobs:
   build:
-    runs-on: ubuntu-latest
+    runs-on: [self-hosted, tachyon]
     steps:
       - run: echo ok
"
        );
    }
}
