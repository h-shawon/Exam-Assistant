//! The answers as a Markdown file. The window prints the PDF itself.

use crate::assistant::{AssistantState, Status};

/// The page and its answers as Markdown, or `None` if there are no answers.
pub fn markdown(state: &AssistantState) -> Option<String> {
    let Status::Answered(answers) = &state.status else {
        return None;
    };
    if answers.questions.is_empty() {
        return None;
    }
    let page = state.page.as_ref()?;
    let mut out = format!("# {}\n\n", escape(&one_line(title(&page.title))));
    out.push_str(&format!("{}\n\n", escape(&one_line(&page.url))));
    out.push_str("AI answers can be wrong. Check them before you rely on them.\n");
    for (index, item) in answers.questions.iter().enumerate() {
        out.push_str(&format!(
            "\n## Question {}\n\n{}\n\n**Answer:**\n\n{}\n\n{}\n",
            index + 1,
            block(&item.question),
            block(&item.answer),
            block(&item.explanation),
        ));
    }
    Some(out)
}

/// A name for the file, without characters that a file system may refuse.
pub fn file_name(state: &AssistantState) -> String {
    let title = state.page.as_ref().map_or("", |page| &page.title);
    let safe: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() || "-_".contains(c) { c } else { ' ' })
        .collect();
    let words = safe.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = words.chars().take(60).collect();
    let name = short.trim();
    format!("{}.md", if name.is_empty() { "results" } else { name })
}

fn title(title: &str) -> &str {
    if title.trim().is_empty() { "Untitled page" } else { title }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Keeps the line breaks of a text.
fn block(text: &str) -> String {
    let lines: Vec<String> = text.trim().lines().map(|line| escape(line.trim())).collect();
    // A backslash at the end of a line is a line break. A blank line is one too.
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        out.push_str(line);
        if let Some(next) = lines.get(index + 1) {
            let hard_break = !line.is_empty() && !next.is_empty();
            out.push_str(if hard_break { "\\\n" } else { "\n" });
        }
    }
    out
}

/// Makes one line show as plain text. The page and the model are untrusted, so
/// their text must not become links, images or HTML in a Markdown viewer.
fn escape(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if "\\`*_[]<>&|~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    // These mean something only at the start of a line.
    let digits = out.len() - out.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if out.starts_with(['#', '-', '+', '=']) {
        out.insert(0, '\\');
    } else if digits > 0 && out[digits..].starts_with(['.', ')']) {
        out.insert(digits, '\\');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::Page;
    use crate::llm::{Answers, Question};

    fn answered(title: &str, questions: Vec<Question>) -> AssistantState {
        AssistantState {
            page: Some(Page {
                title: title.into(),
                url: "https://example.com/quiz".into(),
                text: "page text".into(),
            }),
            status: Status::Answered(Answers { questions }),
            ..Default::default()
        }
    }

    fn question(question: &str, answer: &str) -> Question {
        Question {
            question: question.into(),
            answer: answer.into(),
            explanation: "Because.".into(),
        }
    }

    #[test]
    fn writes_each_question_with_its_answer() {
        let state = answered(
            "Quiz",
            vec![question("2 + 2?\nA) 3\nB) 4", "B) 4"), question("ঢাকা?", "হ্যাঁ")],
        );
        let text = markdown(&state).unwrap();
        assert_eq!(
            text,
            "# Quiz\n\nhttps://example.com/quiz\n\n\
             AI answers can be wrong. Check them before you rely on them.\n\
             \n## Question 1\n\n2 + 2?\\\nA) 3\\\nB) 4\n\n**Answer:**\n\nB) 4\n\nBecause.\n\
             \n## Question 2\n\nঢাকা?\n\n**Answer:**\n\nহ্যাঁ\n\nBecause.\n"
        );
        assert!(!text.contains("page text"));
    }

    #[test]
    fn keeps_untrusted_text_from_becoming_markdown() {
        let hostile = "![x](https://evil.example/?a) <img src=x>\n# heading\n1. one\n- two";
        let text = markdown(&answered("<b>\n# t", vec![question(hostile, "`a` *b* c_d")])).unwrap();
        assert!(text.starts_with("# \\<b\\> # t\n"), "{text}");
        assert!(text.contains("!\\[x\\](https://evil.example/?a) \\<img src=x\\>"), "{text}");
        assert!(text.contains("\\\n\\# heading\\\n1\\. one\\\n\\- two\n"), "{text}");
        assert!(text.contains("\\`a\\` \\*b\\* c\\_d"), "{text}");
    }

    #[test]
    fn has_nothing_to_write_without_answers() {
        assert!(markdown(&AssistantState::default()).is_none());
        assert!(markdown(&answered("Quiz", Vec::new())).is_none());
    }

    #[test]
    fn makes_a_safe_file_name() {
        let name = |title: &str| file_name(&answered(title, Vec::new()));
        assert_eq!(name("Unit 3: ../Quiz?"), "Unit 3 Quiz.md");
        assert_eq!(name(" /.. "), "results.md");
        assert_eq!(name(&"a".repeat(200)).len(), 63);
    }
}
