use anyhow::{Context, Result, ensure};
use std::{fs::File, io::Read, path::Path};

const MAX_FILE: u64 = 256 * 1024;
const MAX_ELEMENTS: usize = 32_768;

pub(super) struct Definition {
    pub index: u32,
    pub elements: Vec<i32>,
    pub division: u32,
    pub auto_increment: bool,
}

pub(super) fn load(runtime: &Path, name: &str) -> Result<Vec<Definition>> {
    ensure!(
        (1..=96).contains(&name.len())
            && name
                .bytes()
                .all(|ch| { ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.') })
            && !name.starts_with('.'),
        "Invalid VNMR table filename {name:?}"
    );
    let path = directories::UserDirs::new()
        .map(|user| user.home_dir().join("vnmrsys/tablib").join(name))
        .into_iter()
        .chain([runtime.join("tablib").join(name)])
        .find(|path| path.is_file())
        .with_context(|| format!("Table {name} was not found in tablib"))?;
    let mut source = String::new();
    File::open(&path)?
        .take(MAX_FILE + 1)
        .read_to_string(&mut source)?;
    ensure!(
        source.len() as u64 <= MAX_FILE,
        "VNMR table file exceeds {MAX_FILE} bytes"
    );
    parse(&source).with_context(|| format!("Read VNMR table {}", path.display()))
}

fn parse(source: &str) -> Result<Vec<Definition>> {
    let mut input = Input(source);
    let mut tables: Vec<Definition> = Vec::new();
    while let Some(ch) = input.peek()? {
        ensure!(matches!(ch, b't' | b'T'), "Expected VNMR table name");
        input.advance();
        let name = input.number()?;
        ensure!(
            (1..=60).contains(&name),
            "VNMR table name must be t1 through t60"
        );
        let index = (name - 1) as u32;
        ensure!(
            tables.iter().all(|table| table.index != index),
            "t{name} was defined twice"
        );
        let auto_increment = input.peek()? == Some(b'+');
        if auto_increment {
            input.advance();
        }
        ensure!(
            input.peek()? == Some(b'='),
            "Expected '=' after VNMR table t{name}"
        );
        input.advance();
        let mut elements = Vec::new();
        let mut division = None;
        let mut inside_division = false;
        while let Some(ch) = input.peek()? {
            match ch {
                b't' | b'T' => break,
                b'{' => {
                    ensure!(
                        !inside_division && division.is_none(),
                        "VNMR table t{name} contains multiple DIVN attributes"
                    );
                    input.advance();
                    inside_division = true;
                }
                b'}' => {
                    ensure!(inside_division, "Unexpected '}}' in VNMR table t{name}");
                    input.advance();
                    division = Some(input.factor()? as u32);
                    inside_division = false;
                }
                b'(' | b'[' => input.repeat(ch, &mut elements)?,
                _ => elements.push(input.number()?),
            }
            ensure!(
                elements.len() <= MAX_ELEMENTS,
                "VNMR table t{name} exceeds {MAX_ELEMENTS} entries"
            );
        }
        ensure!(
            !inside_division && !elements.is_empty(),
            "Incomplete or empty VNMR table t{name}"
        );
        tables.push(Definition {
            index,
            elements,
            division: division.unwrap_or(1),
            auto_increment,
        });
    }
    ensure!(!tables.is_empty(), "VNMR table file is empty");
    Ok(tables)
}

struct Input<'a>(&'a str);

impl Input<'_> {
    fn peek(&mut self) -> Result<Option<u8>> {
        loop {
            self.0 = self
                .0
                .trim_start_matches(|ch: char| ch.is_ascii_whitespace());
            let Some(comment) = self.0.strip_prefix("/*") else {
                return Ok(self.0.bytes().next());
            };
            self.0 = comment
                .split_once("*/")
                .context("Unclosed VNMR table comment")?
                .1;
        }
    }

    fn advance(&mut self) {
        self.0 = &self.0[1..];
    }

    fn number(&mut self) -> Result<i32> {
        self.peek()?;
        let start = usize::from(self.0.starts_with('-'));
        let digits = self.0.as_bytes()[start..]
            .iter()
            .take_while(|ch| ch.is_ascii_digit())
            .count();
        ensure!(digits > 0, "Expected integer in VNMR table");
        let (token, remaining) = self.0.split_at(start + digits);
        self.0 = remaining;
        token.parse().context("VNMR table integer is out of range")
    }

    fn factor(&mut self) -> Result<usize> {
        let factor = self.number()?;
        ensure!(
            (1..=64).contains(&factor),
            "VNMR table repeat and DIVN factors must be in 1–64"
        );
        Ok(factor as usize)
    }

    fn repeat(&mut self, group: u8, elements: &mut Vec<i32>) -> Result<()> {
        self.advance();
        let end = if group == b'(' { b')' } else { b']' };
        let mut values = Vec::new();
        while self.peek()? != Some(end) {
            values.push(self.number()?);
            ensure!(
                values.len() <= 64,
                "VNMR table repeat group exceeds 64 entries"
            );
        }
        self.advance();
        let count = self.factor()?;
        ensure!(!values.is_empty(), "Empty VNMR table repeat group");
        if group == b'(' {
            elements.extend(values.iter().copied().cycle().take(values.len() * count));
        } else {
            for value in values {
                elements.extend(std::iter::repeat_n(value, count));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_files_expand_repeats_and_reject_invalid_definitions() {
        let tables = parse("/* phases */ T1 = (0 -2)2 [1 3]2\nt2 += { 0 1 }4 2").unwrap();
        assert_eq!(tables[0].elements, [0, -2, 0, -2, 1, 1, 3, 3]);
        assert_eq!(tables[1].elements, [0, 1, 2]);
        assert_eq!(tables[1].division, 4);
        assert!(!tables[0].auto_increment);
        assert!(tables[1].auto_increment);
        for malformed in [
            "t1=(0 1)65",
            "t1=[1 2)",
            "t1={0 1",
            "t1++=0 1",
            "t1=0 +1",
            "t1=1 t1=2",
            "t1=/*",
        ] {
            assert!(parse(malformed).is_err(), "{malformed}");
        }
        assert!(load(Path::new("."), "../table").is_err());
    }
}
