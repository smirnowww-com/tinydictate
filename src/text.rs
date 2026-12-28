use tinyasr::Word;

/// Собирает список распознанных слов в готовую строку с учётом флага `join`
/// (для слитного письма) и специальных «слов»-переносов строк от `tinypar`.
pub fn words_to_text(words: &[Word]) -> String {
    let mut out = String::new();
    for w in words {
        if w.text.is_empty() {
            continue;
        }
        if w.text.chars().all(|c| c == '\n') {
            while out.ends_with(' ') {
                out.pop();
            }
            out.push_str(&w.text);
            continue;
        }
        if !out.is_empty() && !w.join && !out.ends_with('\n') {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out.trim_start_matches(|c: char| c.is_whitespace() && c != '\n')
        .trim_end()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(text: &str, join: bool) -> Word {
        Word {
            text: text.to_string(),
            start: 0.0,
            end: 0.1,
            join,
        }
    }

    #[test]
    fn joins_words_with_spaces_and_punctuation() {
        let ws = vec![w("Привет,", false), w("как", false), w("дела?", false)];
        assert_eq!(words_to_text(&ws), "Привет, как дела?");
    }

    #[test]
    fn respects_join_flag() {
        let ws = vec![w("中文", false), w("测试", true)];
        assert_eq!(words_to_text(&ws), "中文测试");
    }

    #[test]
    fn handles_paragraph_breaks() {
        let ws = vec![
            w("Первый", false),
            w("абзац.", false),
            w("\n\n", true),
            w("Второй", true),
            w("абзац.", false),
        ];
        assert_eq!(words_to_text(&ws), "Первый абзац.\n\nВторой абзац.");
    }
}
