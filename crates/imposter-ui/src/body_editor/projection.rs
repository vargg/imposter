use std::collections::BTreeSet;
use std::ops::Range;

use crate::viewer::{self, Outline};

pub(super) struct Value {
    pub path: String,
    pub source: Range<usize>,
    pub depth: usize,
}

pub(super) struct Fold {
    pub value: usize,
    pub inside: Range<usize>,
}

pub(super) struct Document {
    pub source: String,
    pub formatted: Result<String, serde_json::Error>,
    pub values: Vec<Value>,
    pub folds: Vec<Fold>,
}

impl Document {
    pub fn new(source: &str) -> Self {
        let mut values = Vec::new();
        let mut folds = Vec::new();
        let formatted = viewer::check_json_template(source).map(|()| {
            let mut spans: Vec<(usize, usize, usize)> = Vec::new();
            let formatted = viewer::reindent_mapped(source, |raw, out, len| {
                if let Some((prev_raw, prev_out, prev_len)) = spans.last_mut()
                    && *prev_raw + *prev_len == raw
                    && *prev_out + *prev_len == out
                {
                    *prev_len += len;
                } else {
                    spans.push((raw, out, len));
                }
            });
            let source_at = |out: usize| {
                let span = spans.partition_point(|&(_, start, _)| start <= out);
                let &(raw, start, len) = spans.get(span.checked_sub(1)?)?;
                (out < start + len).then(|| raw + out - start)
            };
            for line in Outline::build(&formatted).into_iter().flat_map(|o| o.lines) {
                let Some(range) = line.value else { continue };
                let Some(start) = source_at(range.start) else {
                    continue;
                };
                let Some(last) = source_at(range.end - 1) else {
                    continue;
                };
                if line.close.is_some() && source[start..last].contains('\n') {
                    folds.push(Fold {
                        value: values.len(),
                        inside: start + 1..last,
                    });
                }
                values.push(Value {
                    path: line.path,
                    source: start..last + 1,
                    depth: line.depth,
                });
            }
            formatted
        });
        Self {
            source: source.to_owned(),
            formatted,
            values,
            folds,
        }
    }

    pub fn value_at(&self, at: usize) -> Option<&Value> {
        self.values
            .iter()
            .rev()
            .find(|value| value.source.contains(&at))
    }
}

/// One ellipsis per visible fold. Only its two boundaries have source positions.
pub(super) struct Projection {
    pub text: String,
    pub hidden: Vec<Hidden>,
}

pub(super) struct Hidden {
    pub source: Range<usize>,
    pub display: Range<usize>,
}

impl Projection {
    pub fn new(source: &str, folds: &[Fold], collapsed: &BTreeSet<usize>) -> Self {
        let mut text = String::new();
        let mut hidden = Vec::new();
        let mut start = 0;
        for Fold { inside, .. } in folds {
            if inside.start < start || !collapsed.contains(&inside.start) {
                continue;
            }
            text.push_str(&source[start..inside.start]);
            let display = text.len();
            text.push('…');
            hidden.push(Hidden {
                source: inside.clone(),
                display: display..text.len(),
            });
            start = inside.end;
        }
        text.push_str(&source[start..]);
        Self { text, hidden }
    }

    pub fn source_at(&self, display: usize) -> usize {
        let preceding = self
            .hidden
            .partition_point(|fold| fold.display.end <= display);
        preceding.checked_sub(1).map_or(display, |index| {
            let fold = &self.hidden[index];
            fold.source.end + (display - fold.display.end)
        })
    }

    /// A caret hidden by a new fold moves to the start of the ellipsis.
    pub fn display_at(&self, source: usize) -> usize {
        let preceding = self
            .hidden
            .partition_point(|fold| fold.source.start <= source);
        preceding.checked_sub(1).map_or(source, |index| {
            let fold = &self.hidden[index];
            if source < fold.source.end {
                fold.display.start
            } else {
                fold.display.end + (source - fold.source.end)
            }
        })
    }
}

/// Shift anchors through the part of a source edit that changed. The opener and closer must
/// both survive and still form a fold in the validated document.
pub(super) fn retain_folds(old: &Document, new: &Document, collapsed: &mut BTreeSet<usize>) {
    if collapsed.is_empty() {
        return;
    }
    if new.folds.is_empty() {
        collapsed.clear();
        return;
    }
    let (before, after) = (old.source.as_str(), new.source.as_str());
    let prefix = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = before.as_bytes()[prefix..]
        .iter()
        .rev()
        .zip(after.as_bytes()[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let shift = |at| {
        if at < prefix {
            Some(at)
        } else if at >= before.len() - suffix {
            Some(after.len() - (before.len() - at))
        } else {
            None
        }
    };
    *collapsed = old
        .folds
        .iter()
        .filter(|fold| collapsed.contains(&fold.inside.start))
        .filter_map(|fold| {
            let start = shift(fold.inside.start - 1)? + 1;
            let end = shift(fold.inside.end)?;
            let index = new.folds.partition_point(|fold| fold.inside.start < start);
            (new.folds.get(index)?.inside == (start..end)).then_some(start)
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_folds_map_to_original_utf8_and_preserve_surrounding_source() {
        let raw = "{\n \"é\": [\n  {{n}},\n  \"…\u{1f980}\"\n ]  , \"keep\":2\n}";
        let doc = Document::new(raw);
        let nested = &doc.folds[1];
        assert_eq!(doc.values[nested.value].path, "$.é");
        let display = Projection::new(raw, &doc.folds, &BTreeSet::from([nested.inside.start]));
        assert_eq!(display.text, "{\n \"é\": […]  , \"keep\":2\n}");
        for (offset, _) in display.text.char_indices() {
            let mapped = display.source_at(offset);
            assert!(raw.is_char_boundary(mapped));
            assert_eq!(display.display_at(mapped), offset);
        }
        let hidden = &display.hidden[0];
        assert_eq!(display.source_at(hidden.display.end), nested.inside.end);
        assert_eq!(
            display.display_at(nested.inside.start + 2),
            hidden.display.start
        );
    }

    #[test]
    fn folds_follow_shifting_offsets_and_clear_on_invalid_json() {
        let old = Document::new("{\n \"b\": [\n 0\n ]\n}");
        let new = Document::new("{\n \"a\": \"\u{1f980}\", \"b\": [\n 0\n ]\n}");
        let mut collapsed = BTreeSet::from([old.folds[1].inside.start]);
        retain_folds(&old, &new, &mut collapsed);
        assert_eq!(collapsed, BTreeSet::from([new.folds[1].inside.start]));
        retain_folds(&new, &Document::new("{"), &mut collapsed);
        assert!(collapsed.is_empty());
    }
}
