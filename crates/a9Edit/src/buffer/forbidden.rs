// Copyright (c) Microsoft Corporation.
// Licensed under the MIT License.

//! Warning rules operate on displayed graphemes, without modifying line breaks.

use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use super::ruby::{AnnotationKind, Ruby};
use crate::helpers::{CoordType, Point};
use crate::unicode::MeasurementConfig;

#[derive(Clone, Debug, Default)]
pub struct ForbiddenRules {
    pub line_start: String,
    pub line_end: String,
    pub paragraph_start_allowed: String,
    pub inseparable: Vec<String>,
    pub wrapped_brackets: String,
    pub line_start_second: String,
    pub line_end_second: String,
    pub wrap_boundaries_only: bool,
    pub min_last_line_width: CoordType,
    pub warn_odd_halfwidth: bool,
    pub warn_ruby_overflow: bool,
}

impl ForbiddenRules {
    pub fn bugs_alert() -> Self {
        Self {
            line_start: "、。）」』】〕〉》｝ー々ぁぃぅぇぉっゃゅょァィゥェォッャュョ゛゜〟！？!?"
                .into(),
            line_end: "「『（【〔〈《｛〝".into(),
            wrapped_brackets: "()[]{}<>（）［］｛｝〈〉《》「」『』【】〔〕〖〗〘〙〚〛".into(),
            line_start_second: "。）」』】〕〉》｝〟！？!?".into(),
            line_end_second: "「『（【〔〈《｛〝。）」』】〕〉》｝〟！？!?".into(),
            wrap_boundaries_only: true,
            min_last_line_width: 6,
            warn_odd_halfwidth: true,
            warn_ruby_overflow: true,
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        fn printable(text: &str) -> bool {
            text.chars().all(|ch| {
                !ch.is_control()
                    && !matches!(ch, '\u{2028}' | '\u{2029}' | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
            })
        }
        for (text, field) in [
            (&self.line_start, "forbidden.line_start"),
            (&self.line_end, "forbidden.line_end"),
            (&self.wrapped_brackets, "forbidden.wrapped_brackets"),
            (&self.line_start_second, "forbidden.line_start_second"),
            (&self.line_end_second, "forbidden.line_end_second"),
            (&self.paragraph_start_allowed, "forbidden.paragraph_start_allowed"),
        ] {
            if !printable(text) {
                return Err(field);
            }
        }
        for sequence in &self.inseparable {
            let bytes = sequence.as_bytes();
            if !printable(sequence)
                || MeasurementConfig::new(&bytes).goto_offset(usize::MAX).logical_pos.x < 2
            {
                return Err(
                    "forbidden.inseparable: each entry must contain at least two display characters",
                );
            }
        }
        Ok(())
    }
}

pub(super) struct Cell {
    pub source: Range<usize>,
    pub text: String,
    pub pos: Point,
    pub width: CoordType,
}

#[derive(Clone, Debug)]
pub(super) struct Warning {
    pub source: Range<usize>,
    pub pos: Point,
    pub width: CoordType,
    pub reasons: Vec<String>,
}

#[derive(Default)]
pub(super) struct WarningCache {
    pub key: Option<(u32, CoordType, bool)>,
    pub lines: BTreeMap<usize, Rc<Vec<Warning>>>,
}

pub(super) fn warnings(
    cells: &[Cell],
    rules: &ForbiddenRules,
    annotations: &[Ruby],
    wrap_width: CoordType,
) -> Vec<Warning> {
    let mut marked: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut mark = |range: Range<usize>, message: String| {
        for index in range {
            let reasons = marked.entry(index).or_default();
            if !reasons.contains(&message) {
                reasons.push(message.clone());
            }
        }
    };
    let mut start = 0;
    for row in cells.chunk_by(|left, right| left.pos.y == right.pos.y) {
        let end = start + row.len();
        let after_wrap = start > 0;
        let before_wrap = end < cells.len();
        let head = row[0].text.chars().next().unwrap_or('\0');
        let tail = row[row.len() - 1].text.chars().next().unwrap_or('\0');

        if after_wrap && rules.wrapped_brackets.contains(head) {
            mark(start..start + 1, format!("警告: 括弧行頭（「{head}」）"));
        } else if (after_wrap || !rules.wrap_boundaries_only)
            && rules.line_start.contains(head)
            && (after_wrap || !rules.paragraph_start_allowed.contains(head))
        {
            mark(start..start + 1, format!("警告: 行頭禁則（「{head}」）"));
        }
        if (before_wrap || !rules.wrap_boundaries_only) && rules.line_end.contains(tail) {
            mark(end - 1..end, format!("警告: 行末禁則（「{tail}」）"));
        }
        if row.len() >= 2 {
            if after_wrap
                && let Some(ch) = row[1].text.chars().next()
                && rules.line_start_second.contains(ch)
            {
                mark(start + 1..start + 2, format!("警告: 行頭2文字目禁則（「{ch}」）"));
            }
            if before_wrap
                && let Some(ch) = row[row.len() - 2].text.chars().next()
                && rules.line_end_second.contains(ch)
            {
                mark(end - 2..end - 1, format!("警告: 行末2文字目禁則（「{ch}」）"));
            }
        }
        if after_wrap && !before_wrap && rules.min_last_line_width > 0 {
            let width = row.iter().map(|cell| cell.width).sum::<CoordType>();
            if width <= rules.min_last_line_width {
                mark(start..end, format!("警告: 最終行僅少（表示幅 {width}）"));
            }
        }
        if rules.warn_odd_halfwidth {
            let count = row.iter().filter(|cell| cell.width == 1).count();
            if count % 2 != 0 {
                mark(start..end, format!("警告: 半角奇数（半角 {count} 文字）"));
            }
        }
        start = end;
    }

    let mut text = String::new();
    let mut offsets = Vec::with_capacity(cells.len() + 1);
    for cell in cells {
        offsets.push(text.len());
        text.push_str(&cell.text);
    }
    offsets.push(text.len());
    for sequence in &rules.inseparable {
        if sequence.is_empty() {
            continue;
        }
        for start in 0..cells.len() {
            let from = offsets[start];
            if !text[from..].starts_with(sequence) {
                continue;
            }
            let Ok(end) = offsets.binary_search(&(from + sequence.len())) else {
                continue;
            };
            if end > start && cells[start].pos.y != cells[end - 1].pos.y {
                mark(
                    start..end,
                    format!("警告: 分離禁止文字列「{sequence}」が行の境界で分離しています"),
                );
            }
        }
    }
    for annotation in annotations {
        let AnnotationKind::Ruby(reading) = &annotation.kind else {
            continue;
        };
        let base = &annotation.base;
        let start = cells.partition_point(|cell| cell.source.end <= base.start);
        let end = cells.partition_point(|cell| cell.source.start < base.end);
        if start == end {
            continue;
        }
        if cells[start].pos.y != cells[end - 1].pos.y {
            mark(start..end, "警告: ルビの母字が行の境界で分離しています".to_string());
        }
        if rules.warn_ruby_overflow
            && reading.chars().count() > (wrap_width - cells[start].pos.x) as usize
        {
            mark(start..end, "警告: ルビの読みが行末からはみ出しています".to_string());
        }
    }
    marked
        .into_iter()
        .map(|(index, reasons)| Warning {
            source: cells[index].source.clone(),
            pos: cells[index].pos,
            width: cells[index].width,
            reasons,
        })
        .collect()
}
