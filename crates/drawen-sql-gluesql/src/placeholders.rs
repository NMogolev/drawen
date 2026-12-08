use drawen_sql::{Error, Result};

/// Rewrites `?` placeholders into `GlueSQL`'s `$1`, `$2`, ... form and returns
/// the number of positional parameters.
///
/// `GlueSQL` binds only numbered placeholders, while the Drawen contract uses `?`
/// for positional binding. Existing `$N` placeholders pass through unchanged.
/// Question marks inside string literals, quoted identifiers, and comments are
/// left alone.
pub(crate) fn rewrite(sql: &str) -> Result<(String, usize)> {
    let mut scanner = Scanner {
        characters: sql.chars().peekable(),
        output: String::with_capacity(sql.len()),
        state: State::Normal,
        question_marks: 0,
        saw_dollar: false,
        max_dollar: 0,
    };
    scanner.run()?;

    if scanner.question_marks > 0 && scanner.saw_dollar {
        return Err(Error::statement(
            "mixing `?` and `$N` placeholders in one statement is not supported",
        ));
    }

    let parameter_count = if scanner.question_marks > 0 {
        scanner.question_marks
    } else {
        scanner.max_dollar
    };
    Ok((scanner.output, parameter_count))
}

struct Scanner<'a> {
    characters: std::iter::Peekable<std::str::Chars<'a>>,
    output: String,
    state: State,
    question_marks: usize,
    saw_dollar: bool,
    max_dollar: usize,
}

impl Scanner<'_> {
    fn run(&mut self) -> Result<()> {
        while let Some(character) = self.characters.next() {
            match self.state {
                State::Normal => self.normal(character)?,
                State::SingleQuote => self.single_quote(character),
                State::DoubleQuote => self.double_quote(character),
                State::Backtick => self.backtick(character),
                State::LineComment => self.line_comment(character),
                State::BlockComment => self.block_comment(character),
            }
        }
        Ok(())
    }

    fn normal(&mut self, character: char) -> Result<()> {
        match character {
            '\'' => {
                self.state = State::SingleQuote;
                self.output.push(character);
            }
            '"' => {
                self.state = State::DoubleQuote;
                self.output.push(character);
            }
            '`' => {
                self.state = State::Backtick;
                self.output.push(character);
            }
            '-' if self.characters.peek() == Some(&'-') => {
                self.state = State::LineComment;
                self.output.push(character);
            }
            '/' if self.characters.peek() == Some(&'*') => {
                self.state = State::BlockComment;
                self.output.push(character);
            }
            '?' => {
                self.question_marks += 1;
                self.output.push('$');
                self.output.push_str(&self.question_marks.to_string());
            }
            '$' => self.dollar()?,
            _ => self.output.push(character),
        }
        Ok(())
    }

    fn dollar(&mut self) -> Result<()> {
        let mut digits = String::new();
        while let Some(next) = self.characters.peek().copied() {
            if next.is_ascii_digit() {
                digits.push(next);
                self.characters.next();
            } else {
                break;
            }
        }

        if digits.is_empty() {
            self.output.push('$');
            return Ok(());
        }

        let index = digits
            .parse::<usize>()
            .map_err(|_| Error::statement(format!("invalid placeholder `${digits}`")))?;
        if index == 0 {
            return Err(Error::statement(
                "numbered placeholders start at `$1`, not `$0`",
            ));
        }
        self.saw_dollar = true;
        self.max_dollar = self.max_dollar.max(index);
        self.output.push('$');
        self.output.push_str(&digits);
        Ok(())
    }

    fn single_quote(&mut self, character: char) {
        self.output.push(character);
        if character == '\\' {
            self.push_next();
        } else if character == '\'' {
            if self.characters.peek() == Some(&'\'') {
                self.push_next();
            } else {
                self.state = State::Normal;
            }
        }
    }

    fn double_quote(&mut self, character: char) {
        self.output.push(character);
        if character == '"' {
            if self.characters.peek() == Some(&'"') {
                self.push_next();
            } else {
                self.state = State::Normal;
            }
        }
    }

    fn backtick(&mut self, character: char) {
        self.output.push(character);
        if character == '`' {
            if self.characters.peek() == Some(&'`') {
                self.push_next();
            } else {
                self.state = State::Normal;
            }
        }
    }

    fn line_comment(&mut self, character: char) {
        self.output.push(character);
        if character == '\n' {
            self.state = State::Normal;
        }
    }

    fn block_comment(&mut self, character: char) {
        self.output.push(character);
        if character == '*' && self.characters.peek() == Some(&'/') {
            self.push_next();
            self.state = State::Normal;
        }
    }

    fn push_next(&mut self) {
        if let Some(next) = self.characters.next() {
            self.output.push(next);
        }
    }
}

#[derive(Clone, Copy)]
enum State {
    Normal,
    SingleQuote,
    DoubleQuote,
    Backtick,
    LineComment,
    BlockComment,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_marks_become_numbered_placeholders() {
        assert_eq!(rewrite("SELECT ?").expect("valid"), ("SELECT $1".into(), 1));
        assert_eq!(
            rewrite("SELECT ?, ?, ?").expect("valid"),
            ("SELECT $1, $2, $3".into(), 3)
        );
    }

    #[test]
    fn numbered_placeholders_pass_through() {
        assert_eq!(
            rewrite("SELECT $2, $1").expect("valid"),
            ("SELECT $2, $1".into(), 2)
        );
        assert_eq!(rewrite("SELECT 1").expect("valid"), ("SELECT 1".into(), 0));
    }

    #[test]
    fn quoted_text_and_identifiers_are_untouched() {
        assert_eq!(
            rewrite("SELECT '?' AS \"?\", `?` FROM t").expect("valid"),
            ("SELECT '?' AS \"?\", `?` FROM t".into(), 0)
        );
        assert_eq!(
            rewrite("SELECT 'it''s ?'").expect("valid"),
            ("SELECT 'it''s ?'".into(), 0)
        );
    }

    #[test]
    fn comments_are_untouched() {
        assert_eq!(
            rewrite("SELECT ? -- what?\nFROM t").expect("valid"),
            ("SELECT $1 -- what?\nFROM t".into(), 1)
        );
        assert_eq!(
            rewrite("SELECT ? /* ? */ FROM t").expect("valid"),
            ("SELECT $1 /* ? */ FROM t".into(), 1)
        );
    }

    #[test]
    fn mixing_styles_is_rejected() {
        let error = rewrite("SELECT ?, $1").expect_err("mixed styles");
        assert_eq!(error.kind(), drawen_sql::ErrorKind::Statement);
        assert!(error.driver_text().contains("mixing"));
    }

    #[test]
    fn zero_numbered_placeholder_is_rejected() {
        let error = rewrite("SELECT $0").expect_err("zero index");
        assert_eq!(error.kind(), drawen_sql::ErrorKind::Statement);
        assert!(error.driver_text().contains("$1"));
    }
}
