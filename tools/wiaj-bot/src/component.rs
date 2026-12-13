//! A text component sent as network NBT (text display metadata index 23), decoded to its plain
//! text and its root colour (plan 18 phase 7: `expect_text`, `expect_text_color`).

/// One NBT value (only what a text component uses is kept apart).
#[derive(Clone, Debug, PartialEq)]
pub enum Nbt {
    Str(String),
    List(Vec<Nbt>),
    Compound(Vec<(String, Nbt)>),
    Other,
}

impl Nbt {
    fn get(&self, key: &str) -> Option<&Nbt> {
        match self {
            Nbt::Compound(v) => v.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        if self.b.len() < n {
            return Err("truncated NBT".into());
        }
        let (a, rest) = self.b.split_at(n);
        self.b = rest;
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<usize, String> {
        let a = self.take(2)?;
        Ok(usize::from(u16::from_be_bytes([a[0], a[1]])))
    }

    fn i32(&mut self) -> Result<i32, String> {
        let a = self.take(4)?;
        Ok(i32::from_be_bytes([a[0], a[1], a[2], a[3]]))
    }

    fn string(&mut self) -> Result<String, String> {
        let n = self.u16()?;
        // Modified UTF-8; the test texts are ASCII, anything else decodes lossily.
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }

    fn value(&mut self, ty: u8, depth: u32) -> Result<Nbt, String> {
        if depth > 32 {
            return Err("NBT nested too deep".into());
        }
        Ok(match ty {
            1 => {
                self.take(1)?;
                Nbt::Other
            }
            2 => {
                self.take(2)?;
                Nbt::Other
            }
            3 | 5 => {
                self.take(4)?;
                Nbt::Other
            }
            4 | 6 => {
                self.take(8)?;
                Nbt::Other
            }
            7 => {
                let n = usize::try_from(self.i32()?).map_err(|_| "negative array")?;
                self.take(n)?;
                Nbt::Other
            }
            8 => Nbt::Str(self.string()?),
            9 => {
                let t = self.u8()?;
                let n = self.i32()?;
                let mut v = Vec::new();
                for _ in 0..n.max(0) {
                    v.push(self.value(t, depth + 1)?);
                }
                Nbt::List(v)
            }
            10 => {
                let mut v = Vec::new();
                loop {
                    let t = self.u8()?;
                    if t == 0 {
                        break;
                    }
                    let k = self.string()?;
                    v.push((k, self.value(t, depth + 1)?));
                }
                Nbt::Compound(v)
            }
            11 => {
                let n = usize::try_from(self.i32()?).map_err(|_| "negative array")?;
                self.take(n.saturating_mul(4))?;
                Nbt::Other
            }
            12 => {
                let n = usize::try_from(self.i32()?).map_err(|_| "negative array")?;
                self.take(n.saturating_mul(8))?;
                Nbt::Other
            }
            other => return Err(format!("NBT tag type {other}")),
        })
    }
}

/// Parses a network NBT tag (type byte, then the unnamed payload).
pub fn parse(bytes: &[u8]) -> Result<Nbt, String> {
    let mut r = Reader { b: bytes };
    let t = r.u8()?;
    let v = r.value(t, 0)?;
    if !r.b.is_empty() {
        return Err("trailing bytes after the NBT tag".into());
    }
    Ok(v)
}

fn flatten(c: &Nbt, out: &mut String) {
    match c {
        Nbt::Str(s) => out.push_str(s),
        Nbt::List(v) => v.iter().for_each(|x| flatten(x, out)),
        Nbt::Compound(_) => {
            if let Some(Nbt::Str(t)) = c.get("text") {
                out.push_str(t);
            }
            if let Some(Nbt::List(extra)) = c.get("extra") {
                extra.iter().for_each(|x| flatten(x, out));
            }
        }
        Nbt::Other => {}
    }
}

/// The decoded component of a text display.
#[derive(Clone, Debug, PartialEq)]
pub struct Component {
    /// Plain text split at `\n`, every line trimmed, trailing empty lines dropped.
    pub lines: Vec<String>,
    /// The root `color` (`#RRGGBB` or a name), if any.
    pub color: Option<String>,
}

impl Component {
    /// The lines joined by `|` (the scenario notation).
    pub fn joined(&self) -> String {
        self.lines.join("|")
    }
}

/// Decodes the network NBT of a text component.
pub fn decode(bytes: &[u8]) -> Result<Component, String> {
    let c = parse(bytes)?;
    let mut text = String::new();
    flatten(&c, &mut text);
    let mut lines: Vec<String> = text.split('\n').map(|l| l.trim().to_owned()).collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let color = match c.get("color") {
        Some(Nbt::Str(s)) => Some(s.clone()),
        _ => None,
    };
    Ok(Component { lines, color })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Vec<u8> {
        let mut out = vec![];
        out.extend_from_slice(&u16::try_from(v.len()).unwrap().to_be_bytes());
        out.extend_from_slice(v.as_bytes());
        out
    }

    #[test]
    fn decodes_a_sign_side_component() {
        // {text:"", color:"#660000", extra:[{text:"Front"}, {text:"\n"}, {text:"Two"}, {text:"\n"}, {text:" "}]}
        let mut b = vec![0x0A];
        b.push(8);
        b.extend(s("text"));
        b.extend(s(""));
        b.push(8);
        b.extend(s("color"));
        b.extend(s("#660000"));
        b.push(9);
        b.extend(s("extra"));
        b.push(10);
        b.extend_from_slice(&5i32.to_be_bytes());
        for t in ["Front", "\n", "Two", "\n", " "] {
            b.push(8);
            b.extend(s("text"));
            b.extend(s(t));
            b.push(0);
        }
        b.push(0);
        let c = decode(&b).unwrap();
        assert_eq!(c.joined(), "Front|Two");
        assert_eq!(c.color.as_deref(), Some("#660000"));
        // a bare string tag
        let mut b = vec![8];
        b.extend(s(" "));
        let c = decode(&b).unwrap();
        assert!(c.lines.is_empty());
        assert!(decode(&[0x0A, 8, 0]).is_err());
    }
}
