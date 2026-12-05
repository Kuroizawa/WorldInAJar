//! Line-based scenario language. See docs/BOT_TESTING.md for the full reference.
//!
//! One step per line, `#` starts a comment, arguments are whitespace separated and may be
//! quoted with "double quotes". A step prefixed with `soft` reports FAIL but does not stop the
//! scenario. Coordinates: a plain number is absolute, `~n` is relative to the anchor block
//! (set by `anchor`), `$name` in place of x refers to a position saved with `save_pos`.
//! Placeholders: `{bot}` = bot name, `{ax} {ay} {az}` = anchor block coordinates.

use std::collections::HashMap;
use std::io::Write as _;
use std::time::{Duration, Instant};

use pumpkin_protocol::java::server::play::SPlayerInput;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

use crate::net::{Bot, lock};

pub struct Step {
    pub line: usize,
    pub soft: bool,
    pub op: String,
    pub args: Vec<String>,
    pub text: String,
}

pub fn parse(src: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for (i, raw) in src.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut toks = tokenize(line).map_err(|e| format!("line {}: {e}", i + 1))?;
        let mut soft = false;
        if toks.first().map(String::as_str) == Some("soft") {
            soft = true;
            toks.remove(0);
        }
        if toks.is_empty() {
            continue;
        }
        let op = toks.remove(0);
        // Printable form without the trailing comment.
        let mut text = if soft { String::from("soft ") } else { String::new() };
        text.push_str(&op);
        for t in &toks {
            if t.contains(' ') || t.is_empty() {
                text.push_str(&format!(" \"{t}\""));
            } else {
                text.push_str(&format!(" {t}"));
            }
        }
        steps.push(Step { line: i + 1, soft, op, args: toks, text });
    }
    Ok(steps)
}

fn tokenize(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    let mut had = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_q = !in_q;
                had = true;
            }
            '\\' if in_q => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            '#' if !in_q && cur.is_empty() && !had => break,
            c if c.is_whitespace() && !in_q => {
                if had || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    had = false;
                }
            }
            c => cur.push(c),
        }
    }
    if in_q {
        return Err("unterminated quote".into());
    }
    if had || !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

pub struct Ctx {
    pub bot: Bot,
    pub host: String,
    pub port: u16,
    pub console: Option<String>,
    pub server_log: Option<String>,
    log_cursor: usize,
    anchor: Vector3<i32>,
    saved: HashMap<String, Vector3<f64>>,
    vars: HashMap<String, String>,
    msg_cursor: usize,
    entity_cursor: usize,
    entity_mark: usize,
    pickup_cursor: usize,
    world_cursor: u32,
    death_cursor: u32,
    pub passed: usize,
    pub failed: usize,
    report: Option<std::fs::File>,
}

fn parse_duration(s: &str) -> Result<Duration, String> {
    let bad = || format!("bad duration '{s}' (use 20t, 500ms, 2s)");
    if let Some(t) = s.strip_suffix('t') {
        let n: u64 = t.parse().map_err(|_| bad())?;
        return Ok(Duration::from_millis(n * 50));
    }
    if let Some(t) = s.strip_suffix("ms") {
        return Ok(Duration::from_millis(t.parse().map_err(|_| bad())?));
    }
    let t = s.strip_suffix('s').unwrap_or(s);
    let f: f64 = t.parse().map_err(|_| bad())?;
    Ok(Duration::from_secs_f64(f))
}

fn face_id(s: &str) -> Result<u8, String> {
    Ok(match s {
        "down" | "bottom" | "0" => 0,
        "up" | "top" | "1" => 1,
        "north" | "2" => 2,
        "south" | "3" => 3,
        "west" | "4" => 4,
        "east" | "5" => 5,
        _ => return Err(format!("bad face '{s}' (down/up/north/south/west/east)")),
    })
}

enum Outcome {
    Ok,
    Pass(String),
    Fail(String),
}

impl Ctx {
    pub fn new(bot: Bot, host: String, port: u16, console: Option<String>, server_log: Option<String>, report: Option<String>) -> Self {
        let log_cursor = server_log
            .as_deref()
            .and_then(|p| std::fs::read(p).ok())
            .map_or(0, |b| b.len());
        let (pos, worlds, deaths) = {
            let s = lock(&bot.state);
            (s.pos, s.world_changes, s.deaths)
        };
        Self {
            bot,
            host,
            port,
            console,
            server_log,
            log_cursor,
            anchor: Vector3::new(pos.x.floor() as i32, pos.y.floor() as i32, pos.z.floor() as i32),
            saved: HashMap::new(),
            vars: HashMap::new(),
            msg_cursor: 0,
            entity_cursor: 0,
            entity_mark: 0,
            pickup_cursor: 0,
            world_cursor: worlds,
            death_cursor: deaths,
            passed: 0,
            failed: 0,
            report: report.and_then(|p| std::fs::File::create(p).ok()),
        }
    }

    fn subst(&self, s: &str) -> String {
        let mut s = s.to_string();
        for (k, v) in &self.vars {
            s = s.replace(&format!("{{{k}}}"), v);
        }
        s.replace("{bot}", &self.bot.name)
            .replace("{ax}", &self.anchor.x.to_string())
            .replace("{ay}", &self.anchor.y.to_string())
            .replace("{az}", &self.anchor.z.to_string())
    }

    fn coord(&self, s: &str, axis: usize) -> Result<f64, String> {
        let base = match axis {
            0 => self.anchor.x,
            1 => self.anchor.y,
            _ => self.anchor.z,
        };
        if let Some(r) = s.strip_prefix('~') {
            let d: f64 = if r.is_empty() { 0.0 } else { r.parse().map_err(|_| format!("bad coordinate '{s}'"))? };
            Ok(f64::from(base) + d)
        } else {
            s.parse().map_err(|_| format!("bad coordinate '{s}'"))
        }
    }

    /// Reads a position from args[i..]: either `$name` (1 token) or x y z (3 tokens).
    fn pos_arg(&self, args: &[String], i: usize) -> Result<(Vector3<f64>, usize), String> {
        let first = args.get(i).ok_or("missing position")?;
        if let Some(spec) = first.strip_prefix('$') {
            // `$name` or `$name:dx,dy,dz` (offset added to the saved position).
            let (name, off) = spec.split_once(':').unwrap_or((spec, "0,0,0"));
            let p = self.saved.get(name).ok_or(format!("no saved position '{name}'"))?;
            let o: Vec<f64> = off.split(',').filter_map(|t| t.parse().ok()).collect();
            let [dx, dy, dz] = o.as_slice() else {
                return Err(format!("bad offset in '{first}' (use $name:dx,dy,dz)"));
            };
            return Ok((Vector3::new(p.x + dx, p.y + dy, p.z + dz), 1));
        }
        let x = self.coord(first, 0)?;
        let y = self.coord(args.get(i + 1).ok_or("missing y")?, 1)?;
        let z = self.coord(args.get(i + 2).ok_or("missing z")?, 2)?;
        Ok((Vector3::new(x, y, z), 3))
    }

    fn block_arg(&self, args: &[String], i: usize) -> Result<(BlockPos, usize), String> {
        let (p, n) = self.pos_arg(args, i)?;
        Ok((BlockPos::new(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32), n))
    }

    fn timeout_arg(args: &[String], i: usize, default: f64) -> Result<Duration, String> {
        args.get(i).map_or(Ok(Duration::from_secs_f64(default)), |s| parse_duration(s))
    }

    fn emit(&mut self, line: &str) {
        println!("{line}");
        let _ = std::io::stdout().flush();
        self.bot.transcript.log(line);
        if let Some(f) = self.report.as_mut() {
            let _ = writeln!(f, "{line}");
        }
    }

    async fn poll<T, F: FnMut(&mut Self) -> Option<T>>(&mut self, timeout: Duration, mut f: F) -> Option<T> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(r) = f(self) {
                return Some(r);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn recent_messages(&self) -> String {
        let s = lock(&self.bot.state);
        let start = s.messages.len().saturating_sub(6);
        s.messages
            .get(start..)
            .unwrap_or_default()
            .iter()
            .map(|m| format!("[{}] {}", m.kind, m.text))
            .collect::<Vec<_>>()
            .join(" / ")
    }

    fn read_log_tail(&self) -> String {
        let Some(p) = &self.server_log else { return String::new() };
        let bytes = std::fs::read(p).unwrap_or_default();
        let tail = bytes.get(self.log_cursor.min(bytes.len())..).unwrap_or_default();
        strip_ansi(&String::from_utf8_lossy(tail))
    }

    pub async fn run(&mut self, steps: &[Step]) -> bool {
        for step in steps {
            let disconnected = lock(&self.bot.state).disconnected.clone();
            if let Some(reason) = disconnected.filter(|_| step.op != "reconnect") {
                self.failed += 1;
                let msg = format!("FAIL [line {}] bot is disconnected ({reason}); cannot run: {}", step.line, step.text);
                self.emit(&msg);
                return false;
            }
            let t0 = Instant::now();
            self.bot.transcript.log(&format!("--- step line {}: {}", step.line, step.text));
            let res = self.exec(step).await;
            let secs = t0.elapsed().as_secs_f64();
            match res {
                Ok(Outcome::Ok) => {}
                Ok(Outcome::Pass(d)) => {
                    self.passed += 1;
                    let m = format!("PASS [line {}] {} ({secs:.1}s){}", step.line, step.text, if d.is_empty() { String::new() } else { format!(" -> {d}") });
                    self.emit(&m);
                }
                Ok(Outcome::Fail(d)) | Err(d) => {
                    self.failed += 1;
                    let m = format!("FAIL [line {}] {} ({secs:.1}s) -> {d}", step.line, step.text);
                    self.emit(&m);
                    if !step.soft {
                        let m = "     scenario stopped at the first hard failure (prefix a step with `soft` to continue)".to_string();
                        self.emit(&m);
                        return false;
                    }
                }
            }
        }
        true
    }

    #[allow(clippy::too_many_lines)]
    async fn exec(&mut self, step: &Step) -> Result<Outcome, String> {
        let a: Vec<String> = step.args.iter().map(|s| self.subst(s)).collect();
        let joined = a.join(" ");
        let bot = &self.bot;
        match step.op.as_str() {
            // ---------------------------------------------------------------- actions
            "console" => {
                let path = self.console.clone().ok_or("no --console fifo given")?;
                bot.transcript.log(&format!(">> console: {joined}"));
                let mut f = std::fs::OpenOptions::new().write(true).open(&path).map_err(|e| format!("open console: {e}"))?;
                writeln!(f, "{joined}").map_err(|e| format!("write console: {e}"))?;
                Ok(Outcome::Ok)
            }
            "cmd" => {
                bot.command(joined.trim_start_matches('/')).await?;
                Ok(Outcome::Ok)
            }
            "wait" => {
                let d = parse_duration(a.first().map_or("1s", String::as_str))?;
                tokio::time::sleep(d).await;
                Ok(Outcome::Ok)
            }
            "anchor" => {
                let p = lock(&bot.state).pos;
                self.anchor = Vector3::new(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
                bot.transcript.log(&format!("anchor = {} {} {}", self.anchor.x, self.anchor.y, self.anchor.z));
                Ok(Outcome::Ok)
            }
            "save_pos" => {
                let name = a.first().ok_or("save_pos <name>")?.clone();
                let p = lock(&bot.state).pos;
                bot.transcript.log(&format!("saved ${name} = {:.2} {:.2} {:.2}", p.x, p.y, p.z));
                self.saved.insert(name, p);
                Ok(Outcome::Ok)
            }
            "move" => {
                let (p, _) = self.pos_arg(&a, 0)?;
                bot.transcript.log(&format!(">> move {:.2} {:.2} {:.2}", p.x, p.y, p.z));
                bot.move_to(p, true).await?;
                Ok(Outcome::Ok)
            }
            "walk" => {
                let (target, n) = self.pos_arg(&a, 0)?;
                let speed: f64 = a.get(n).map_or(Ok(0.2), |s| s.parse().map_err(|_| "bad speed"))?;
                let start = lock(&bot.state).pos;
                let dist = ((target.x - start.x).powi(2) + (target.y - start.y).powi(2) + (target.z - start.z).powi(2)).sqrt();
                let steps = (dist / speed.max(0.01)).ceil().max(1.0) as u32;
                bot.transcript.log(&format!(">> walk to {:.2} {:.2} {:.2} in {steps} ticks", target.x, target.y, target.z));
                // Face the walking direction like a player does.
                let (dx, dz) = (target.x - start.x, target.z - start.z);
                if dx.abs() + dz.abs() > 1e-6 {
                    let yaw = (-dx).atan2(dz).to_degrees() as f32;
                    let pitch = lock(&bot.state).pitch;
                    bot.look(yaw, pitch).await?;
                }
                let start_teleports = lock(&bot.state).teleports;
                for i in 1..=steps {
                    if lock(&bot.state).disconnected.is_some() {
                        break;
                    }
                    let f = f64::from(i) / f64::from(steps);
                    let p = Vector3::new(start.x + (target.x - start.x) * f, start.y + (target.y - start.y) * f, start.z + (target.z - start.z) * f);
                    // A server teleport during the walk (portal!) ends the walk.
                    // Never send a step that was computed before a server teleport (it would
                    // drag the player back across the portal).
                    if !bot.move_unless_teleported(p, start_teleports).await? {
                        bot.transcript.log("walk interrupted by a server teleport");
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Ok(Outcome::Ok)
            }
            "look" => {
                let yaw: f32 = a.first().ok_or("look <yaw> <pitch>")?.parse().map_err(|_| "bad yaw")?;
                let pitch: f32 = a.get(1).ok_or("look <yaw> <pitch>")?.parse().map_err(|_| "bad pitch")?;
                bot.look(yaw, pitch).await?;
                Ok(Outcome::Ok)
            }
            "look_at" => {
                let (b, _) = self.block_arg(&a, 0)?;
                bot.look_at(Vector3::new(f64::from(b.0.x) + 0.5, f64::from(b.0.y) + 0.5, f64::from(b.0.z) + 0.5)).await?;
                Ok(Outcome::Ok)
            }
            "sneak" | "sprint" | "jump" => {
                let on = a.first().is_none_or(|s| s == "on" || s == "true");
                let flag = match step.op.as_str() {
                    "sneak" => SPlayerInput::SNEAK,
                    "sprint" => SPlayerInput::SPRINT,
                    _ => SPlayerInput::JUMP,
                };
                bot.set_input(flag, on).await?;
                Ok(Outcome::Ok)
            }
            "hotbar" => {
                let n: i16 = a.first().ok_or("hotbar <0-8>")?.parse().map_err(|_| "bad slot")?;
                if !(0..=8).contains(&n) {
                    return Err("hotbar slot must be 0..8".into());
                }
                bot.hotbar(n).await?;
                Ok(Outcome::Ok)
            }
            "use_on" => {
                let (b, n) = self.block_arg(&a, 0)?;
                let face = face_id(a.get(n).ok_or("use_on <x y z> <face> [cursor=x,y,z]")?)?;
                let cursor = match a.get(n + 1).and_then(|c| c.strip_prefix("cursor=")) {
                    Some(c) => {
                        let v: Vec<f32> = c.split(',').filter_map(|t| t.parse().ok()).collect();
                        match v.as_slice() {
                            [x, y, z] => Some(Vector3::new(*x, *y, *z)),
                            _ => return Err(format!("bad cursor '{c}' (cursor=0.5,0.8,1.0)")),
                        }
                    }
                    None => None,
                };
                bot.use_on(b, face, cursor).await?;
                Ok(Outcome::Ok)
            }
            "use_item" => {
                bot.use_item().await?;
                Ok(Outcome::Ok)
            }
            "break" => {
                let (b, n) = self.block_arg(&a, 0)?;
                let face = a.get(n).map_or(Ok(1), |s| face_id(s))?;
                let ticks: u64 = a.get(n + 1).map_or(Ok(12), |s| s.parse().map_err(|_| "bad ticks"))?;
                bot.break_block(b, face, ticks).await?;
                Ok(Outcome::Ok)
            }
            "drop" => {
                bot.drop_held(a.first().is_some_and(|s| s == "stack")).await?;
                Ok(Outcome::Ok)
            }
            "swap_hands" => {
                bot.swap_hands().await?;
                Ok(Outcome::Ok)
            }
            "click" => {
                let window: i32 = a.first().ok_or("click <window> <slot> [button] [mode]")?.parse().map_err(|_| "bad window")?;
                let slot: i16 = a.get(1).ok_or("click <window> <slot>")?.parse().map_err(|_| "bad slot")?;
                let button: i8 = a.get(2).map_or(Ok(0), |s| s.parse().map_err(|_| "bad button"))?;
                let mode: i32 = a.get(3).map_or(Ok(0), |s| s.parse().map_err(|_| "bad mode"))?;
                bot.click(window, slot, button, mode).await?;
                Ok(Outcome::Ok)
            }
            "disconnect" => {
                bot.disconnect().await;
                Ok(Outcome::Ok)
            }
            "reconnect" => {
                let d = parse_duration(a.first().map_or("1s", String::as_str))?;
                bot.disconnect().await;
                tokio::time::sleep(d).await;
                let transcript = bot.transcript.clone();
                let name = bot.name.clone();
                let new_bot = Bot::connect(&self.host, self.port, &name, transcript).await?;
                self.bot = new_bot;
                let s = lock(&self.bot.state);
                self.msg_cursor = 0;
                self.entity_cursor = 0;
                self.entity_mark = 0;
                self.pickup_cursor = 0;
                self.world_cursor = s.world_changes;
                self.death_cursor = s.deaths;
                let p = s.pos;
                drop(s);
                Ok(Outcome::Pass(format!("rejoined at {:.2} {:.2} {:.2}", p.x, p.y, p.z)))
            }
            "respawn" => {
                bot.respawn().await?;
                Ok(Outcome::Ok)
            }
            "mark" => {
                let s = lock(&bot.state);
                self.msg_cursor = s.messages.len();
                self.entity_cursor = s.item_entities.len();
                self.entity_mark = s.item_entities.len();
                self.pickup_cursor = s.pickups.len();
                self.world_cursor = s.world_changes;
                self.death_cursor = s.deaths;
                drop(s);
                self.log_cursor = self.server_log.as_deref().and_then(|p| std::fs::read(p).ok()).map_or(0, |b| b.len());
                Ok(Outcome::Ok)
            }
            "print_state" => {
                let s = lock(&bot.state);
                let inv: Vec<String> = s.inventory.iter().map(|(k, i)| format!("{k}:{}", i.describe())).collect();
                let line = format!(
                    "STATE pos {:.2} {:.2} {:.2} yaw {:.1} pitch {:.1} dim {} gm {} world_changes {} health {:.1} held_slot {} inv [{}]",
                    s.pos.x, s.pos.y, s.pos.z, s.yaw, s.pitch, s.dimension, s.gamemode, s.world_changes, s.health, s.selected_slot, inv.join(", ")
                );
                drop(s);
                self.emit(&line);
                Ok(Outcome::Ok)
            }
            "echo" => {
                self.emit(&format!("INFO {joined}"));
                Ok(Outcome::Ok)
            }

            // ------------------------------------------------------------- assertions
            "expect_chat" => {
                let needle = a.first().ok_or("expect_chat <text> [timeout]")?.clone();
                let t = Self::timeout_arg(&a, 1, 5.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let hit = s.messages.iter().enumerate().skip(c.msg_cursor).find(|(_, m)| m.text.contains(&needle)).map(|(i, m)| (i, m.text.clone()));
                        drop(s);
                        hit.map(|(i, text)| {
                            c.msg_cursor = i + 1;
                            text
                        })
                    })
                    .await;
                Ok(match found {
                    Some(t) => Outcome::Pass(format!("\"{t}\"")),
                    None => Outcome::Fail(format!("no message containing \"{needle}\"; last messages: {}", self.recent_messages())),
                })
            }
            "capture_chat" => {
                // capture_chat <var> <prefix> [timeout]: the text after <prefix> in the next
                // matching message becomes {var}.
                let var = a.first().ok_or("capture_chat <var> <prefix> [timeout]")?.clone();
                let prefix = a.get(1).ok_or("capture_chat <var> <prefix> [timeout]")?.clone();
                let t = Self::timeout_arg(&a, 2, 5.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let hit = s.messages.iter().enumerate().skip(c.msg_cursor).find_map(|(i, m)| {
                            m.text.find(&prefix).map(|p| (i, m.text.get(p + prefix.len()..).unwrap_or_default().trim().to_string()))
                        });
                        drop(s);
                        hit.map(|(i, v)| {
                            c.msg_cursor = i + 1;
                            v
                        })
                    })
                    .await;
                Ok(match found {
                    Some(v) => {
                        self.vars.insert(var.clone(), v.clone());
                        Outcome::Pass(format!("{{{var}}} = \"{v}\""))
                    }
                    None => Outcome::Fail(format!("no message containing \"{prefix}\"; last messages: {}", self.recent_messages())),
                })
            }
            "expect_no_chat" => {
                let needle = a.first().ok_or("expect_no_chat <text> [duration]")?.clone();
                let t = Self::timeout_arg(&a, 1, 2.0)?;
                let cursor = self.msg_cursor;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        s.messages.iter().skip(cursor).find(|m| m.text.contains(&needle)).map(|m| m.text.clone())
                    })
                    .await;
                Ok(match found {
                    Some(t) => Outcome::Fail(format!("unexpected message \"{t}\"")),
                    None => Outcome::Pass(String::new()),
                })
            }
            "expect_inv" | "expect_no_inv" => {
                let needle = a.first().ok_or("expect_inv <text> [timeout]")?.clone();
                let want = step.op == "expect_inv";
                let t = Self::timeout_arg(&a, 1, 5.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let hit = s.inventory.iter().find(|(_, i)| i.describe().contains(&needle)).map(|(k, i)| format!("slot {k}: {}", i.describe()));
                        match (want, hit) {
                            (true, Some(h)) => Some(h),
                            (false, None) => Some(String::new()),
                            _ => None,
                        }
                    })
                    .await;
                let inv = {
                    let s = lock(&self.bot.state);
                    s.inventory.iter().map(|(k, i)| format!("{k}:{}", i.describe())).collect::<Vec<_>>().join(", ")
                };
                Ok(match found {
                    Some(h) => Outcome::Pass(h),
                    None if want => Outcome::Fail(format!("no inventory item matching \"{needle}\"; inventory: [{inv}]")),
                    None => Outcome::Fail(format!("inventory still has \"{needle}\": [{inv}]")),
                })
            }
            "expect_slot" => {
                // expect_slot <window-0 slot> <text|empty> [timeout]
                let slot: i16 = a.first().ok_or("expect_slot <slot> <text|empty> [timeout]")?.parse().map_err(|_| "bad slot")?;
                let needle = a.get(1).ok_or("expect_slot <slot> <text|empty> [timeout]")?.clone();
                let t = Self::timeout_arg(&a, 2, 3.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        match (needle.as_str(), s.inventory.get(&slot)) {
                            ("empty", None) => Some("empty".to_string()),
                            (n, Some(i)) if n != "empty" && i.describe().contains(n) => Some(i.describe()),
                            _ => None,
                        }
                    })
                    .await;
                let cur = lock(&self.bot.state).inventory.get(&slot).map_or("empty".into(), |i| i.describe());
                Ok(match found {
                    Some(d) => Outcome::Pass(d),
                    None => Outcome::Fail(format!("slot {slot} is {cur}")),
                })
            }
            "expect_held" | "expect_held_empty" => {
                let needle = a.first().cloned().unwrap_or_default();
                let want_empty = step.op == "expect_held_empty";
                let t = Self::timeout_arg(&a, usize::from(!want_empty), 3.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        match (want_empty, s.held()) {
                            (true, None) => Some("empty".into()),
                            (false, Some(i)) if i.describe().contains(&needle) => Some(i.describe()),
                            _ => None,
                        }
                    })
                    .await;
                let held = {
                    let s = lock(&self.bot.state);
                    format!("slot {}: {}", s.selected_slot, s.held().map_or("empty".into(), |i| i.describe()))
                };
                Ok(match found {
                    Some(h) => Outcome::Pass(h),
                    None => Outcome::Fail(format!("held item is {held}")),
                })
            }
            "expect_world_change" => {
                let t = Self::timeout_arg(&a, 0, 5.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        (s.world_changes > c.world_cursor).then(|| (s.world_changes, s.dimension.clone()))
                    })
                    .await;
                Ok(match found {
                    Some((n, dim)) => {
                        self.world_cursor = n;
                        Outcome::Pass(format!("world change #{n} (dimension type {dim})"))
                    }
                    None => Outcome::Fail("no respawn/world-change packet received".into()),
                })
            }
            "expect_no_world_change" => {
                let t = Self::timeout_arg(&a, 0, 2.0)?;
                let cursor = self.world_cursor;
                let found = self.poll(t, |c| (lock(&c.bot.state).world_changes > cursor).then_some(())).await;
                Ok(if found.is_some() { Outcome::Fail("unexpected world change".into()) } else { Outcome::Pass(String::new()) })
            }
            "expect_near" | "expect_far" => {
                let (p, n) = self.pos_arg(&a, 0)?;
                let r: f64 = a.get(n).ok_or("expect_near <pos> <radius> [timeout]")?.parse().map_err(|_| "bad radius")?;
                let t = Self::timeout_arg(&a, n + 1, 5.0)?;
                let near = step.op == "expect_near";
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state).pos;
                        let d = ((s.x - p.x).powi(2) + (s.y - p.y).powi(2) + (s.z - p.z).powi(2)).sqrt();
                        ((near && d <= r) || (!near && d >= r)).then(|| format!("distance {d:.2} at {:.2} {:.2} {:.2}", s.x, s.y, s.z))
                    })
                    .await;
                let s = lock(&self.bot.state).pos;
                let d = ((s.x - p.x).powi(2) + (s.y - p.y).powi(2) + (s.z - p.z).powi(2)).sqrt();
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail(format!("bot at {:.2} {:.2} {:.2}, distance {d:.2} to {:.2} {:.2} {:.2}", s.x, s.y, s.z, p.x, p.y, p.z)),
                })
            }
            "expect_item_entity" => {
                let (p, n) = self.pos_arg(&a, 0)?;
                let r: f64 = a.get(n).map_or(Ok(4.0), |s| s.parse().map_err(|_| "bad radius"))?;
                let t = Self::timeout_arg(&a, n + 1, 5.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let hit = s.item_entities.iter().enumerate().skip(c.entity_cursor).find(|(_, e)| {
                            ((e.pos.x - p.x).powi(2) + (e.pos.y - p.y).powi(2) + (e.pos.z - p.z).powi(2)).sqrt() <= r
                        }).map(|(i, e)| (i, e.id, e.pos));
                        drop(s);
                        hit.map(|(i, id, pos)| {
                            c.entity_cursor = i + 1;
                            format!("item entity {id} at {:.2} {:.2} {:.2}", pos.x, pos.y, pos.z)
                        })
                    })
                    .await;
                let all: Vec<String> = lock(&self.bot.state).item_entities.iter().map(|e| format!("{}@{:.1},{:.1},{:.1}", e.id, e.pos.x, e.pos.y, e.pos.z)).collect();
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail(format!("no new item entity within {r} of {:.1} {:.1} {:.1}; seen: [{}]", p.x, p.y, p.z, all.join(" "))),
                })
            }
            "pickup" => {
                // pickup [radius] [timeout]: walk onto the nearest live item entity (following it
                // while it moves) until the server reports this bot collected an item.
                let r: f64 = a.first().map_or(Ok(6.0), |s| s.parse().map_err(|_| "bad radius"))?;
                let t = Self::timeout_arg(&a, 1, 5.0)?;
                let deadline = Instant::now() + t;
                let me = lock(&bot.state).entity_id;
                loop {
                    let (target, done) = {
                        let s = lock(&bot.state);
                        let done = s.pickups.iter().skip(self.pickup_cursor).any(|p| p.collector == me);
                        let me_pos = s.pos;
                        // Only items that appeared since the last `mark`.
                        let target = s
                            .item_entities
                            .iter()
                            .skip(self.entity_mark)
                            .filter(|e| !e.removed)
                            .map(|e| (e.pos, ((e.pos.x - me_pos.x).powi(2) + (e.pos.z - me_pos.z).powi(2)).sqrt()))
                            .filter(|(_, d)| *d <= r)
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                            .map(|(p, _)| Vector3::new(p.x, me_pos.y, p.z));
                        (target, done)
                    };
                    if done {
                        let s = lock(&bot.state);
                        let hit = s.pickups.iter().enumerate().skip(self.pickup_cursor).find(|(_, p)| p.collector == me).map(|(i, p)| (i, p.entity_id));
                        drop(s);
                        if let Some((i, e)) = hit {
                            self.pickup_cursor = i + 1;
                            return Ok(Outcome::Pass(format!("picked up entity {e}")));
                        }
                    }
                    if Instant::now() >= deadline {
                        return Ok(Outcome::Fail(format!("nothing picked up (nearest item: {target:?})")));
                    }
                    if let Some(p) = target {
                        bot.move_to(p, true).await?;
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }
            "expect_pickup" => {
                let t = Self::timeout_arg(&a, 0, 5.0)?;
                let me = lock(&self.bot.state).entity_id;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let hit = s.pickups.iter().enumerate().skip(c.pickup_cursor).find(|(_, p)| p.collector == me).map(|(i, p)| (i, p.entity_id, p.amount));
                        drop(s);
                        hit.map(|(i, e, n)| {
                            c.pickup_cursor = i + 1;
                            format!("picked up entity {e} (amount {n})")
                        })
                    })
                    .await;
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail("no take-item packet for this bot".into()),
                })
            }
            "expect_block" => {
                let (b, n) = self.block_arg(&a, 0)?;
                let name = a.get(n).ok_or("expect_block <x y z> <block name> [timeout]")?.clone();
                let t = Self::timeout_arg(&a, n + 1, 3.0)?;
                let key = (b.0.x, b.0.y, b.0.z);
                let found = self
                    .poll(t, |c| lock(&c.bot.state).blocks.get(&key).filter(|v| v.contains(&name)).cloned())
                    .await;
                let last = lock(&self.bot.state).blocks.get(&key).cloned();
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail(format!(
                        "last block update at {} {} {} was {}",
                        key.0, key.1, key.2,
                        last.unwrap_or_else(|| "never received (only changes after chunk load are seen)".into())
                    )),
                })
            }
            "expect_log" | "expect_no_log" => {
                let needle = a.first().ok_or("expect_log <text> [timeout]")?.clone();
                let want = step.op == "expect_log";
                let t = Self::timeout_arg(&a, 1, if want { 5.0 } else { 0.0 })?;
                let found = self
                    .poll(t, |c| {
                        let tail = c.read_log_tail();
                        let hit = tail.lines().find(|l| l.contains(&needle)).map(str::to_string);
                        match (want, hit) {
                            (true, Some(h)) => Some(h),
                            (false, Some(h)) => Some(format!("!{h}")),
                            _ => None,
                        }
                    })
                    .await;
                Ok(match (want, found) {
                    (true, Some(h)) => Outcome::Pass(h.chars().take(200).collect()),
                    (true, None) => Outcome::Fail(format!("server log has no line containing \"{needle}\"")),
                    (false, Some(h)) => Outcome::Fail(format!("server log line: {}", h.trim_start_matches('!').chars().take(300).collect::<String>())),
                    (false, None) => Outcome::Pass(String::new()),
                })
            }
            "expect_dead" => {
                let t = Self::timeout_arg(&a, 0, 5.0)?;
                let found = self.poll(t, |c| {
                    let s = lock(&c.bot.state);
                    (s.deaths > c.death_cursor).then_some(s.deaths)
                }).await;
                Ok(match found {
                    Some(n) => {
                        self.death_cursor = n;
                        Outcome::Pass(String::new())
                    }
                    None => Outcome::Fail("bot did not die".into()),
                })
            }
            "expect_health" => {
                let min: f32 = a.first().ok_or("expect_health <min>")?.parse().map_err(|_| "bad number")?;
                let h = lock(&self.bot.state).health;
                Ok(if h >= min { Outcome::Pass(format!("health {h:.1}")) } else { Outcome::Fail(format!("health {h:.1} < {min}")) })
            }
            "expect_connected" => {
                let t = Self::timeout_arg(&a, 0, 0.0)?;
                tokio::time::sleep(t).await;
                let d = lock(&self.bot.state).disconnected.clone();
                Ok(match d {
                    None => Outcome::Pass(String::new()),
                    Some(r) => Outcome::Fail(r),
                })
            }
            other => Err(format!("unknown step '{other}'")),
        }
    }
}

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' && it.peek() == Some(&'[') {
            it.next();
            for n in it.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}
