//! Keep the chronological transcript lossless. The size limit applies only
//! to the convenient single-file view, never to the numbered reading parts.
use super::{Role, Turn};
use crate::runtime;
use anyhow::{Result, ensure};
use std::{borrow::Cow, path::Path};

pub(super) const NOTE_LIMIT: usize = 180_000;
const PART_LIMIT: usize = 12_000;

fn boundary(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn write_parts(folder: &Path, mut text: &str) -> Result<usize> {
    let mut n = 0;
    while !text.is_empty() {
        runtime::check()?;
        let mut end = text.len();
        if end > PART_LIMIT {
            end = boundary(text, PART_LIMIT);
            // Prefer a complete paragraph. Still make progress on an enormous line.
            for sep in ["\n\n", "\n", " "] {
                if let Some(i) = text[..end].rfind(sep)
                    && i >= PART_LIMIT / 2
                {
                    end = i + sep.len();
                    break;
                }
            }
        }
        n += 1;
        runtime::write_private(
            &folder.join(format!("part-{n:04}.md")),
            &text.as_bytes()[..end],
        )?;
        text = &text[end..];
    }
    Ok(n)
}

fn excerpt(text: &str, budget: usize) -> Cow<'_, str> {
    if text.len() <= budget {
        return Cow::Borrowed(text);
    }
    let gap = "\n… [полный текст в частях] …\n";
    let half = (budget - gap.len()) / 2;
    let start = boundary(text, half);
    let mut end = text.len() - half;
    while !text.is_char_boundary(end) {
        end += 1;
    }
    Cow::Owned(format!("{}{}{}", &text[..start], gap, &text[end..]))
}

// The two anchors must survive even if either message alone exceeds the
// entire note budget. Fill the remaining space with recent corrections first.
fn overview(turns: &[Turn], mut left: usize) -> String {
    let users = turns
        .iter()
        .enumerate()
        .filter(|(_, t)| t.role == Role::User)
        .map(|(i, _)| i);
    let mut kept = vec![None; turns.len()];
    if let (Some(first), Some(last)) = (users.clone().next(), users.clone().next_back()) {
        let mut include = |i: usize, budget: usize| {
            let text = excerpt(&turns[i].text, budget - turns[i].overhead());
            let used = turns[i].overhead() + text.len();
            kept[i] = Some(text);
            used
        };
        if first != last {
            let reserved = turns[first].size().min(left / 2);
            left -= include(last, left - reserved);
        }
        left -= include(first, left);
    }
    for i in users.rev().chain((0..turns.len()).rev()) {
        if kept[i].is_none() && turns[i].size() <= left {
            left -= turns[i].size();
            kept[i] = Some(Cow::Borrowed(&turns[i].text));
        }
    }
    let mut output = String::new();
    for (turn, entry) in turns.iter().zip(kept) {
        if let Some(text) = entry {
            turn.role.write(&mut output, &text);
        }
    }
    output
}

impl Turn {
    fn overhead(&self) -> usize {
        self.role.heading().len() + 4
    }
    fn size(&self) -> usize {
        self.text.len() + self.overhead()
    }
}
impl Role {
    fn write(self, out: &mut String, text: &str) {
        out.push_str(self.heading());
        out.push_str("\n\n");
        out.push_str(text);
        out.push_str("\n\n");
    }
}

pub(super) fn save(
    folder: &Path,
    mut header: String,
    turns: &[Turn],
    pending: bool,
) -> Result<usize> {
    let mut transcript = String::new();
    for t in turns {
        t.role.write(&mut transcript, &t.text);
    }
    if pending {
        header.push_str("Итоговый ответ на последнюю просьбу отсутствует.\n\n");
    }
    let parts = if header.len() + transcript.len() > PART_LIMIT && !transcript.is_empty() {
        let count = write_parts(folder, &transcript)?;
        header.push_str(&format!(
            "Полная переписка в этой папке. Прочитай файлы по порядку от part-0001.md до part-{count:04}.md. Всего частей — {count}.\n\n"
        ));
        count
    } else {
        0
    };
    if header.len() + transcript.len() > NOTE_LIMIT {
        header.push_str("Часть ранней истории и другие сообщения могли не попасть в обзор. В пронумерованных файлах сохранена вся извлечённая переписка.\n\n");
        let left = NOTE_LIMIT.saturating_sub(header.len());
        ensure!(
            left > 1024,
            "The source paths are too long for a history note."
        );
        header.push_str(&overview(turns, left));
    } else {
        header.push_str(&transcript);
    }
    runtime::write_private(&folder.join("conversation.md"), header)?;
    Ok(parts)
}
