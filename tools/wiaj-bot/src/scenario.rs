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

use crate::entities::{self, TrackedEntity};
use crate::net::{Bot, State, lock};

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
    /// `windows_opened` at the last `mark` (for `expect_window_opens`).
    windows_opened_mark: u32,
    /// Labels set by `mark <label>`: `(spawn_log index, remove_log index)`.
    labels: HashMap<String, (usize, usize)>,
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
            windows_opened_mark: 0,
            labels: HashMap::new(),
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
            "hotbar_find" => {
                // Selects the hotbar slot holding an item whose description contains <text>
                // (the server may auto-collect stray items, e.g. decaying leaves, into the
                // first free slot, so a scenario cannot assume where a returned jar lands).
                let needle = a.first().ok_or("hotbar_find <text> [timeout]")?.clone();
                let t = Self::timeout_arg(&a, 1, 3.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        s.inventory
                            .iter()
                            .find(|(k, i)| (36..=44).contains(*k) && i.describe().contains(&needle))
                            .map(|(k, i)| (*k, i.describe()))
                    })
                    .await;
                Ok(match found {
                    Some((slot, desc)) => {
                        self.bot.hotbar(slot - 36).await?;
                        Outcome::Pass(format!("hotbar slot {}: {desc}", slot - 36))
                    }
                    None => {
                        let inv = {
                            let s = lock(&self.bot.state);
                            s.inventory.iter().map(|(k, i)| format!("{k}:{}", i.describe())).collect::<Vec<_>>().join(", ")
                        };
                        Outcome::Fail(format!("no hotbar item matching \"{needle}\"; inventory: [{inv}]"))
                    }
                })
            }
            "use_on" => {
                let (b, n) = self.block_arg(&a, 0)?;
                let face = face_id(a.get(n).ok_or("use_on <x y z> <face> [cursor=x,y,z] [hand=off]")?)?;
                let mut cursor = None;
                let mut off_hand = false;
                for opt in a.iter().skip(n + 1) {
                    if let Some(c) = opt.strip_prefix("cursor=") {
                        let v: Vec<f32> = c.split(',').filter_map(|t| t.parse().ok()).collect();
                        cursor = match v.as_slice() {
                            [x, y, z] => Some(Vector3::new(*x, *y, *z)),
                            _ => return Err(format!("bad cursor '{c}' (cursor=0.5,0.8,1.0)")),
                        };
                    } else if opt == "hand=off" {
                        off_hand = true;
                    } else if opt != "hand=main" {
                        return Err(format!("unknown use_on option '{opt}' (cursor=x,y,z or hand=off)"));
                    }
                }
                bot.use_on(b, face, cursor, off_hand).await?;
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
            "click_item" => {
                // click_item <text> [button=0] [mode=0]: a click in the own inventory (window 0) on
                // the first slot whose item description contains <text>.
                let needle = a.first().ok_or("click_item <text> [button] [mode]")?.clone();
                let button: i8 = a.get(1).map_or(Ok(0), |s| s.parse().map_err(|_| "bad button"))?;
                let mode: i32 = a.get(2).map_or(Ok(0), |s| s.parse().map_err(|_| "bad mode"))?;
                let slot = lock(&bot.state).inventory.iter().find(|(_, i)| i.describe().contains(&needle)).map(|(k, _)| *k);
                let Some(slot) = slot else {
                    return Ok(Outcome::Fail(format!("no inventory item contains \"{needle}\"")));
                };
                bot.click(0, slot, button, mode).await?;
                Ok(Outcome::Pass(format!("clicked window slot {slot}")))
            }
            "close_window" => {
                // close_window: Esc on the open container window (sends Close Container).
                bot.close_window().await?;
                Ok(Outcome::Ok)
            }
            "truncate" => {
                // truncate <var> <len>: keeps the first <len> characters of {var} (a UUID: 36).
                let var = a.first().ok_or("truncate <var> <len>")?.clone();
                let len: usize = a.get(1).ok_or("truncate <var> <len>")?.parse().map_err(|_| "bad length")?;
                let cur = self.vars.get(&var).cloned().ok_or_else(|| format!("no variable {var}"))?;
                let cut: String = cur.chars().take(len).collect();
                self.vars.insert(var.clone(), cut.clone());
                Ok(Outcome::Pass(format!("{{{var}}} = \"{cut}\"")))
            }
            "click_window" => {
                // click_window <slot> [button=0] [mode=0]: a click in the open container window.
                let slot: i16 = a.first().ok_or("click_window <slot> [button] [mode]")?.parse().map_err(|_| "bad slot")?;
                let button: i8 = a.get(1).map_or(Ok(0), |s| s.parse().map_err(|_| "bad button"))?;
                let mode: i32 = a.get(2).map_or(Ok(0), |s| s.parse().map_err(|_| "bad mode"))?;
                let id = lock(&bot.state).window.as_ref().map(|w| w.id);
                let Some(id) = id else {
                    return Ok(Outcome::Fail("no container window is open".into()));
                };
                bot.click(id, slot, button, mode).await?;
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
                self.labels.clear();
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
                if let Some(label) = a.first() {
                    self.labels.insert(label.clone(), (s.spawn_log.len(), s.remove_log.len()));
                }
                self.msg_cursor = s.messages.len();
                self.entity_cursor = s.item_entities.len();
                self.entity_mark = s.item_entities.len();
                self.pickup_cursor = s.pickups.len();
                self.world_cursor = s.world_changes;
                self.death_cursor = s.deaths;
                self.windows_opened_mark = s.windows_opened;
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
            "expect_window" => {
                // expect_window <title text> [timeout]: a container window whose title contains the
                // text is open and its content arrived.
                let needle = a.first().ok_or("expect_window <title text> [timeout]")?.clone();
                let t = Self::timeout_arg(&a, 1, 5.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        s.window
                            .as_ref()
                            .filter(|w| w.content_seen && w.title.contains(&needle))
                            .map(|w| format!("window {} type {} \"{}\"", w.id, w.kind, w.title))
                    })
                    .await;
                let cur = lock(&self.bot.state)
                    .window
                    .as_ref()
                    .map_or("no window".to_string(), |w| format!("window {} \"{}\" content={}", w.id, w.title, w.content_seen));
                Ok(match found {
                    Some(d) => Outcome::Pass(d),
                    None => Outcome::Fail(format!("expected a window titled \"{needle}\", have: {cur}")),
                })
            }
            "expect_window_slot" => {
                // expect_window_slot <slot> <text|empty> [timeout]
                let slot: i16 = a.first().ok_or("expect_window_slot <slot> <text|empty> [timeout]")?.parse().map_err(|_| "bad slot")?;
                let needle = a.get(1).ok_or("expect_window_slot <slot> <text|empty> [timeout]")?.clone();
                let t = Self::timeout_arg(&a, 2, 3.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let w = s.window.as_ref()?;
                        match (needle.as_str(), w.slots.get(&slot)) {
                            ("empty", None) => Some("empty".to_string()),
                            (n, Some(i)) if n != "empty" && i.describe().contains(n) => Some(i.describe()),
                            _ => None,
                        }
                    })
                    .await;
                let cur = lock(&self.bot.state)
                    .window
                    .as_ref()
                    .map_or("no window".into(), |w| w.slots.get(&slot).map_or("empty".into(), |i| i.describe()));
                Ok(match found {
                    Some(d) => Outcome::Pass(d),
                    None => Outcome::Fail(format!("window slot {slot} is {cur}")),
                })
            }
            "expect_no_window" => {
                // expect_no_window [timeout]: no container window is open (a close was received).
                let t = Self::timeout_arg(&a, 0, 3.0)?;
                let found = self.poll(t, |c| lock(&c.bot.state).window.is_none().then(|| "no window".to_string())).await;
                let cur = lock(&self.bot.state).window.as_ref().map_or("none".into(), |w| format!("\"{}\"", w.title));
                Ok(match found {
                    Some(d) => Outcome::Pass(d),
                    None => Outcome::Fail(format!("a window is still open: {cur}")),
                })
            }
            "expect_window_opens" => {
                // expect_window_opens <n> [timeout]: the number of Open Screen packets since the
                // start (or the last `mark`) is at least n.
                let n: u32 = a.first().ok_or("expect_window_opens <n> [timeout]")?.parse().map_err(|_| "bad count")?;
                let t = Self::timeout_arg(&a, 1, 3.0)?;
                let base = self.windows_opened_mark;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        (s.windows_opened.saturating_sub(base) >= n).then(|| format!("{} screens opened", s.windows_opened.saturating_sub(base)))
                    })
                    .await;
                let cur = lock(&self.bot.state).windows_opened.saturating_sub(base);
                Ok(match found {
                    Some(d) => Outcome::Pass(d),
                    None => Outcome::Fail(format!("{cur} screens opened since the mark, wanted {n}")),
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
            "expect_gamemode" => {
                // The last game-mode change event (or respawn packet) names this mode.
                let want = a.first().ok_or("expect_gamemode <survival|creative|adventure|spectator> [timeout]")?;
                let code: u8 = match want.as_str() {
                    "survival" => 0,
                    "creative" => 1,
                    "adventure" => 2,
                    "spectator" => 3,
                    _ => return Err("expect_gamemode: survival, creative, adventure or spectator".into()),
                };
                let t = Self::timeout_arg(&a, 1, 5.0)?;
                let found = self.poll(t, |c| (lock(&c.bot.state).gamemode == code).then_some(())).await;
                let (gm, log) = {
                    let s = lock(&self.bot.state);
                    (s.gamemode, s.gamemode_log.clone())
                };
                Ok(match found {
                    Some(()) => Outcome::Pass(format!("game mode {want} (changes seen: {log:?})")),
                    None => Outcome::Fail(format!("game mode is {gm}, wanted {code} ({want}); changes seen: {log:?}")),
                })
            }
            "expect_camera" => {
                // `self`: the camera is on the bot (or nothing was ever sent); `other`: the server
                // attached it to another entity (the followed carrier).
                let want = a.first().ok_or("expect_camera <self|other> [timeout]")?;
                let on_other = match want.as_str() {
                    "other" => true,
                    "self" => false,
                    _ => return Err("expect_camera: self or other".into()),
                };
                let t = Self::timeout_arg(&a, 1, 5.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let other = s.camera.is_some_and(|id| id != s.entity_id);
                        (other == on_other).then(|| format!("camera {:?} (own entity {}, {} packets)", s.camera, s.entity_id, s.camera_packets))
                    })
                    .await;
                let (cam, own, n) = {
                    let s = lock(&self.bot.state);
                    (s.camera, s.entity_id, s.camera_packets)
                };
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail(format!("camera is {cam:?} (own entity {own}, {n} packets), wanted {want}")),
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
            "expect_dimension" => {
                // The dimension type the last respawn / world-change packet named (the interior
                // world is an overworld-type world, so leaving a jar in the nether shows the nether).
                let want = a.first().ok_or("expect_dimension <minecraft:overworld|minecraft:the_nether|minecraft:the_end> [timeout]")?.clone();
                let t = Self::timeout_arg(&a, 1, 5.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        (s.dimension == want).then(|| s.dimension.clone())
                    })
                    .await;
                Ok(match found {
                    Some(d) => Outcome::Pass(format!("dimension {d}")),
                    None => Outcome::Fail(format!("dimension is {:?}, wanted {want}", lock(&self.bot.state).dimension)),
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
            "expect_daytime" => {
                // expect_daytime <ticks> [tolerance] [timeout]: the day time the client shows
                // (mod 24000, advanced since the last clock update) is within `tolerance` (default
                // 200) of `ticks` (mod 24000).
                let usage = "expect_daytime <ticks> [tolerance] [timeout]";
                let want: i64 = a.first().ok_or(usage)?.parse().map_err(|_| "bad ticks")?;
                let tol: i64 = a.get(1).map_or(Ok(200), |v| v.parse().map_err(|_| "bad tolerance"))?;
                let t = Self::timeout_arg(&a, 2, 3.0)?;
                let want = want.rem_euclid(24_000);
                let dist = |d: i64| {
                    let x = (d - want).rem_euclid(24_000);
                    x.min(24_000 - x)
                };
                let found = self
                    .poll(t, |c| {
                        let d = lock(&c.bot.state).day_time()?;
                        (dist(d) <= tol).then_some(d)
                    })
                    .await;
                let st = lock(&self.bot.state);
                Ok(match found {
                    Some(d) => Outcome::Pass(format!("day time {d} ({} clock updates)", st.time_packets)),
                    None => Outcome::Fail(format!(
                        "day time {:?}, wanted {want} +-{tol} ({} clock updates)",
                        st.day_time(),
                        st.time_packets
                    )),
                })
            }
            "expect_weather" => {
                // expect_weather <rain|thunder> <cmp> <level> [timeout]: the client's level (0..1,
                // compared with a 0.05 tolerance for == and !=).
                let usage = "expect_weather <rain|thunder> <cmp> <level> [timeout]";
                let what = a.first().ok_or(usage)?.clone();
                if what != "rain" && what != "thunder" {
                    return Err(usage.into());
                }
                let cmp = Cmp::parse(a.get(1).ok_or(usage)?)?;
                let want: f32 = a.get(2).ok_or(usage)?.parse().map_err(|_| "bad level")?;
                let t = Self::timeout_arg(&a, 3, 3.0)?;
                let level = |st: &State| if what == "rain" { st.rain } else { st.thunder };
                let holds = |got: f32| match cmp {
                    Cmp::Eq => (got - want).abs() <= 0.05,
                    Cmp::Ne => (got - want).abs() > 0.05,
                    Cmp::Ge => got >= want,
                    Cmp::Le => got <= want,
                    Cmp::Gt => got > want,
                    Cmp::Lt => got < want,
                };
                let found = self
                    .poll(t, |c| {
                        let l = level(&lock(&c.bot.state));
                        holds(l).then_some(l)
                    })
                    .await;
                let st = lock(&self.bot.state);
                Ok(match found {
                    Some(l) => Outcome::Pass(format!("{what} {l:.2} ({} weather events)", st.weather_events)),
                    None => Outcome::Fail(format!(
                        "{what} {:.2}, wanted {} {want} (rain {:.2} thunder {:.2} raining {}, {} weather events)",
                        level(&st),
                        cmp.name(),
                        st.rain,
                        st.thunder,
                        st.raining,
                        st.weather_events
                    )),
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
            // ------------------------------------------------- entities (plan 09)
            "expect_entities" => {
                // expect_entities <type> <cmp> <n> [within <radius> of <pos>] [timeout]
                let ty_name = a.first().ok_or(ENTITIES_USAGE)?.clone();
                let ty = entities::type_id(&ty_name).ok_or(format!("unknown entity type '{ty_name}'"))?;
                let cmp = Cmp::parse(a.get(1).ok_or(ENTITIES_USAGE)?)?;
                let n: usize = a.get(2).ok_or(ENTITIES_USAGE)?.parse().map_err(|_| "bad count")?;
                let mut i = 3;
                let mut area: Option<(f64, Vector3<f64>)> = None;
                if a.get(i).map(String::as_str) == Some("within") {
                    let r: f64 = a.get(i + 1).ok_or(ENTITIES_USAGE)?.parse().map_err(|_| "bad radius")?;
                    if a.get(i + 2).map(String::as_str) != Some("of") {
                        return Err(ENTITIES_USAGE.into());
                    }
                    let (p, used) = self.pos_arg(&a, i + 3)?;
                    area = Some((r, p));
                    i += 3 + used;
                }
                let t = Self::timeout_arg(&a, i, 3.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let count = live_entities(&s, ty, area).len();
                        (cmp.holds(count, n) && health(&s).is_none()).then_some(count)
                    })
                    .await;
                let s = lock(&self.bot.state);
                let count = live_entities(&s, ty, area).len();
                Ok(match (found, health(&s)) {
                    (Some(c), _) => Outcome::Pass(format!("{c} {ty_name}")),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => Outcome::Fail(format!(
                        "{count} live {ty_name}{}, wanted {} {n}",
                        area.map_or(String::new(), |(r, p)| format!(" within {r} of {:.1} {:.1} {:.1}", p.x, p.y, p.z)),
                        cmp.name()
                    )),
                })
            }
            "expect_entity_meta" => {
                // expect_entity_meta <type> <field> <value> [all|count=<n>] [timeout] (plan 17
                // phase 5): live entities of <type> whose metadata says <value> for <field>:
                // name|name_visible|description true|false (never sent counts as false),
                // pose standing|crouching|swimming|fall_flying|sleeping, flag:<burning|sneaking|
                // sprinting|swimming|invisible|glowing|gliding> true|false. At least one by
                // default; `all`: every live one (and at least one); `count=<n>`: exactly n.
                let usage = "expect_entity_meta <type> <field> <value> [all|count=<n>] [timeout]";
                let ty_name = a.first().ok_or(usage)?.clone();
                let ty = entities::type_id(&ty_name).ok_or(format!("unknown entity type '{ty_name}'"))?;
                let field = a.get(1).ok_or(usage)?.clone();
                let value = a.get(2).ok_or(usage)?.clone();
                let truth = |v: &str| -> Result<bool, String> {
                    match v {
                        "true" => Ok(true),
                        "false" => Ok(false),
                        other => Err(format!("bad value '{other}'")),
                    }
                };
                let test: Box<dyn Fn(&entities::TrackedEntity) -> bool + Send> = match field.as_str() {
                    "name" => {
                        let w = truth(&value)?;
                        Box::new(move |e| e.seen.name.unwrap_or(false) == w)
                    }
                    "name_visible" => {
                        let w = truth(&value)?;
                        Box::new(move |e| e.seen.name_visible.unwrap_or(false) == w)
                    }
                    "description" => {
                        let w = truth(&value)?;
                        Box::new(move |e| e.seen.description.unwrap_or(false) == w)
                    }
                    "pose" => {
                        let id = match value.as_str() {
                            "standing" => 0,
                            "fall_flying" => 1,
                            "sleeping" => 2,
                            "swimming" => 3,
                            "crouching" => 5,
                            other => return Err(format!("bad pose '{other}'")),
                        };
                        Box::new(move |e| e.seen.pose.unwrap_or(0) == id)
                    }
                    f => {
                        let bit: u8 = match f.strip_prefix("flag:") {
                            Some("burning") => 0x01,
                            Some("sneaking") => 0x02,
                            Some("sprinting") => 0x08,
                            Some("swimming") => 0x10,
                            Some("invisible") => 0x20,
                            Some("glowing") => 0x40,
                            Some("gliding") => 0x80,
                            _ => return Err(format!("bad field '{f}'")),
                        };
                        let w = truth(&value)?;
                        Box::new(move |e| (e.seen.flags.unwrap_or(0) & bit != 0) == w)
                    }
                };
                let mut i = 3;
                let mut all = false;
                let mut want: Option<usize> = None;
                if a.get(i).map(String::as_str) == Some("all") {
                    all = true;
                    i += 1;
                } else if let Some(x) = a.get(i).and_then(|t| t.strip_prefix("count=")) {
                    want = Some(x.parse().map_err(|_| "bad count")?);
                    i += 1;
                }
                let t = Self::timeout_arg(&a, i, 5.0)?;
                let check = |s: &State| -> Option<usize> {
                    let live = live_entities(s, ty, None);
                    let n = live.iter().filter(|e| test(e)).count();
                    let ok = if all {
                        !live.is_empty() && n == live.len()
                    } else {
                        want.map_or(n >= 1, |w| n == w)
                    };
                    ok.then_some(n)
                };
                let found = self.poll(t, |c| check(&lock(&c.bot.state))).await;
                let s = lock(&self.bot.state);
                Ok(match found {
                    Some(n) => Outcome::Pass(format!("{n} {ty_name} with {field} {value}")),
                    None => {
                        let live: Vec<String> = live_entities(&s, ty, None).iter().take(6).map(|e| format!("#{}:{:?}", e.id, e.seen)).collect();
                        Outcome::Fail(format!(
                            "{ty_name} with {field} {value}: wanted {}; live: {}",
                            if all { "all".to_string() } else { want.map_or("at least 1".into(), |w| w.to_string()) },
                            live.join(" ")
                        ))
                    }
                })
            }
            "expect_entity_scale" => {
                // expect_entity_scale <type> <v> [tol=0.001] [count=<n>] [within <radius> of <pos>] [timeout]:
                // live entities of <type> whose `minecraft:scale` attribute (Update Attributes the
                // server sent) is <v>: exactly n of them with count=, else at least one.
                let usage = "expect_entity_scale <type> <v> [tol=0.001] [count=<n>] [within <radius> of <pos>] [timeout]";
                let ty_name = a.first().ok_or(usage)?.clone();
                let ty = entities::type_id(&ty_name).ok_or(format!("unknown entity type '{ty_name}'"))?;
                let v: f64 = a.get(1).ok_or(usage)?.parse().map_err(|_| "bad scale")?;
                let mut i = 2;
                let mut tol = 0.001f64;
                let mut want: Option<usize> = None;
                while let Some(t) = a.get(i) {
                    if let Some(x) = t.strip_prefix("tol=") {
                        tol = x.parse().map_err(|_| "bad tol")?;
                    } else if let Some(x) = t.strip_prefix("count=") {
                        want = Some(x.parse().map_err(|_| "bad count")?);
                    } else {
                        break;
                    }
                    i += 1;
                }
                let mut area: Option<(f64, Vector3<f64>)> = None;
                if a.get(i).map(String::as_str) == Some("within") {
                    let r: f64 = a.get(i + 1).ok_or(usage)?.parse().map_err(|_| "bad radius")?;
                    if a.get(i + 2).map(String::as_str) != Some("of") {
                        return Err(usage.into());
                    }
                    let (p, used) = self.pos_arg(&a, i + 3)?;
                    area = Some((r, p));
                    i += 3 + used;
                }
                let t = Self::timeout_arg(&a, i, 5.0)?;
                let count_of = |s: &State| live_entities(s, ty, area).iter().filter(|e| e.scale_attr.is_some_and(|x| (x - v).abs() <= tol)).count();
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let n = count_of(&s);
                        (want.map_or(n >= 1, |w| n == w) && health(&s).is_none()).then_some(n)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match (found, health(&s)) {
                    (Some(n), _) => Outcome::Pass(format!("{n} {ty_name} with scale {v}")),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => {
                        let all: Vec<String> = live_entities(&s, ty, area).iter().take(6).map(|e| format!("#{}:{:?}@{:.1},{:.1},{:.1}", e.id, e.scale_attr, e.pos.x, e.pos.y, e.pos.z)).collect();
                        Outcome::Fail(format!(
                            "{} {ty_name} with scale {v} (tol {tol}), wanted {}; live: {}",
                            count_of(&s),
                            want.map_or("at least 1".into(), |w| w.to_string()),
                            all.join(" ")
                        ))
                    }
                })
            }
            "expect_scale_seen" => {
                // expect_scale_seen <type> <v> [tol=0.001] [timeout]: the server has sent a
                // `minecraft:scale` attribute of <v> for some entity of <type> (even one that was
                // removed again since).
                let usage = "expect_scale_seen <type> <v> [tol=0.001] [timeout]";
                let ty_name = a.first().ok_or(usage)?.clone();
                let ty = entities::type_id(&ty_name).ok_or(format!("unknown entity type '{ty_name}'"))?;
                let v: f64 = a.get(1).ok_or(usage)?.parse().map_err(|_| "bad scale")?;
                let mut i = 2;
                let mut tol = 0.001f64;
                if let Some(x) = a.get(i).and_then(|t| t.strip_prefix("tol=")) {
                    tol = x.parse().map_err(|_| "bad tol")?;
                    i += 1;
                }
                let t = Self::timeout_arg(&a, i, 5.0)?;
                let seen = |s: &State| -> Vec<i32> {
                    s.scale_log
                        .iter()
                        .filter(|(id, x)| (x - v).abs() <= tol && s.spawn_log.iter().any(|(sid, sty)| sid == id && *sty == ty))
                        .map(|(id, _)| *id)
                        .collect()
                };
                let found = self.poll(t, |c| {
                    let s = lock(&c.bot.state);
                    let n = seen(&s);
                    (!n.is_empty()).then_some(n.len())
                }).await;
                let s = lock(&self.bot.state);
                Ok(match found {
                    Some(n) => Outcome::Pass(format!("scale {v} sent for {n} {ty_name}(s)")),
                    None => Outcome::Fail(format!("no scale {v} (tol {tol}) was sent for a {ty_name}; scales seen: {:?}", s.scale_log)),
                })
            }
            "expect_entity_moves" => {
                // expect_entity_moves <type> <cmp> <n> [timeout]: the live entity of <type> with the
                // most position updates after its spawn has `n` (compared) of them.
                let usage = "expect_entity_moves <type> <cmp> <n> [timeout]";
                let ty_name = a.first().ok_or(usage)?.clone();
                let ty = entities::type_id(&ty_name).ok_or(format!("unknown entity type '{ty_name}'"))?;
                let cmp = Cmp::parse(a.get(1).ok_or(usage)?)?;
                let n: u32 = a.get(2).ok_or(usage)?.parse().map_err(|_| "bad count")?;
                let t = Self::timeout_arg(&a, 3, 5.0)?;
                let most = |s: &State| live_entities(s, ty, None).iter().map(|e| e.moves).max().unwrap_or(0);
                let found = self.poll(t, |c| {
                    let m = most(&lock(&c.bot.state));
                    cmp.holds(m as usize, n as usize).then_some(m)
                }).await;
                Ok(match found {
                    Some(m) => Outcome::Pass(format!("{m} position update(s) of a {ty_name}")),
                    None => Outcome::Fail(format!("{} position update(s) of the most moving {ty_name}, wanted {} {n}", most(&lock(&self.bot.state)), cmp.name())),
                })
            }
            "expect_entity_profile" => {
                // expect_entity_profile <type> [count=<n>] [timeout]: mannequins whose last metadata
                // packet carried a resolvable profile (index 17, serializer 41).
                let usage = "expect_entity_profile <type> [count=<n>] [timeout]";
                let ty_name = a.first().ok_or(usage)?.clone();
                let ty = entities::type_id(&ty_name).ok_or(format!("unknown entity type '{ty_name}'"))?;
                let mut i = 1;
                let mut want: Option<usize> = None;
                if let Some(x) = a.get(i).and_then(|t| t.strip_prefix("count=")) {
                    want = Some(x.parse().map_err(|_| "bad count")?);
                    i += 1;
                }
                let t = Self::timeout_arg(&a, i, 5.0)?;
                let count_of = |s: &State| live_entities(s, ty, None).iter().filter(|e| e.profile.is_some()).count();
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let n = count_of(&s);
                        want.map_or(n >= 1, |w| n == w).then_some(n)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match found {
                    Some(n) => Outcome::Pass(format!("{n} {ty_name} with a profile")),
                    None => Outcome::Fail(format!("{} {ty_name} with a profile, wanted {}", count_of(&s), want.map_or("at least 1".into(), |w| w.to_string()))),
                })
            }
            "expect_entity_spawns_between" => {
                // expect_entity_spawns_between <label_a> <label_b> <type> <cmp> <n>
                let usage = "expect_entity_spawns_between <label_a> <label_b> <type> <cmp> <n>";
                let la = a.first().ok_or(usage)?;
                let lb = a.get(1).ok_or(usage)?;
                let ty_name = a.get(2).ok_or(usage)?.clone();
                let ty = entities::type_id(&ty_name).ok_or(format!("unknown entity type '{ty_name}'"))?;
                let cmp = Cmp::parse(a.get(3).ok_or(usage)?)?;
                let n: usize = a.get(4).ok_or(usage)?.parse().map_err(|_| "bad count")?;
                let (sa, _) = *self.labels.get(la).ok_or(format!("no mark labelled '{la}'"))?;
                let (sb, _) = *self.labels.get(lb).ok_or(format!("no mark labelled '{lb}'"))?;
                let s = lock(&self.bot.state);
                let count = s.spawn_log.get(sa..sb.max(sa)).unwrap_or_default().iter().filter(|(_, t)| *t == ty).count();
                Ok(if cmp.holds(count, n) {
                    Outcome::Pass(format!("{count} {ty_name} spawn packet(s) between '{la}' and '{lb}'"))
                } else {
                    Outcome::Fail(format!("{count} {ty_name} spawn packet(s) between '{la}' and '{lb}', wanted {} {n}", cmp.name()))
                })
            }
            "expect_display_scale" => {
                // expect_display_scale ≈ <v> [tol=0.0005] [count=<n>]: live block displays whose scale
                // is v on all three axes (exactly n of them with count=, else at least one).
                let rest: Vec<&String> = a.iter().filter(|t| t.as_str() != "\u{2248}" && t.as_str() != "~=").collect();
                let v: f32 = rest.first().ok_or("expect_display_scale ≈ <v> [tol=..] [count=n]")?.parse().map_err(|_| "bad scale")?;
                let tol: f32 = rest.iter().find_map(|t| t.strip_prefix("tol=")).map_or(Ok(0.0005), |t| t.parse().map_err(|_| "bad tol"))?;
                let want: Option<usize> = rest.iter().find_map(|t| t.strip_prefix("count=")).map(|t| t.parse().map_err(|_| "bad count")).transpose()?;
                let t = Duration::from_secs(3);
                let ty = entities::block_display_type();
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let n = displays_with_scale(&s, ty, v, tol);
                        (want.map_or(n >= 1, |w| n == w) && health(&s).is_none()).then_some(n)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match (found, health(&s)) {
                    (Some(n), _) => Outcome::Pass(format!("{n} block display(s) with scale {v} (tol {tol})")),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => {
                        let all: Vec<String> = s.entities.values().filter(|e| e.ty == ty).take(5).map(|e| format!("#{}:{:?}", e.id, e.scale)).collect();
                        Outcome::Fail(format!(
                            "{} block display(s) with scale {v} (tol {tol}), wanted {}; first scales: {}",
                            displays_with_scale(&s, ty, v, tol),
                            want.map_or("at least 1".into(), |w| w.to_string()),
                            all.join(" ")
                        ))
                    }
                })
            }
            "expect_display_light" => {
                // expect_display_light <block|*> <cond> <cmp> <n> [timeout]: the number of live block
                // displays of <block> (any with `*`) whose brightness override matches <cond>:
                // `unset` (no override), `set`, or `block<op>K` / `sky<op>K` (op: >= <= == > < !=).
                let usage = "expect_display_light <block|*> <unset|set|block>=K|sky<=K..> <cmp> <n> [timeout]";
                let name = a.first().ok_or(usage)?.clone();
                let cond = LightCond::parse(a.get(1).ok_or(usage)?)?;
                let cmp = Cmp::parse(a.get(2).ok_or(usage)?)?;
                let n: usize = a.get(3).ok_or(usage)?.parse().map_err(|_| "bad count")?;
                let t = Self::timeout_arg(&a, 4, 3.0)?;
                let ty = entities::block_display_type();
                let count_of = |s: &State| -> usize {
                    let all: Vec<&TrackedEntity> = if name == "*" {
                        s.entities.values().filter(|e| e.ty == ty && !e.removed).collect()
                    } else {
                        displays_of_block(s, ty, &name)
                    };
                    all.into_iter().filter(|e| cond.holds(e.light())).count()
                };
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let count = count_of(&s);
                        (cmp.holds(count, n) && health(&s).is_none()).then_some(count)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match (found, health(&s)) {
                    (Some(c), _) => Outcome::Pass(format!("{c} display(s) of {name} with light {}", a.get(1).map_or("", |v| v.as_str()))),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => {
                        let mut seen: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
                        for e in s.entities.values().filter(|e| e.ty == ty && !e.removed) {
                            let k = e.light().map_or("unset".to_owned(), |(b, k)| format!("{b}/{k}"));
                            *seen.entry(k).or_default() += 1;
                        }
                        Outcome::Fail(format!(
                            "{} display(s) of {name} with light {}, wanted {} {n}; all displays by block/sky: {seen:?}",
                            count_of(&s),
                            a.get(1).map_or("", |v| v.as_str()),
                            cmp.name()
                        ))
                    }
                })
            }
            "expect_display_block" => {
                // expect_display_block <block name> <cmp> <n> [timeout]
                let usage = "expect_display_block <block name> <cmp> <n> [timeout]";
                let name = a.first().ok_or(usage)?.clone();
                let cmp = Cmp::parse(a.get(1).ok_or(usage)?)?;
                let n: usize = a.get(2).ok_or(usage)?.parse().map_err(|_| "bad count")?;
                let t = Self::timeout_arg(&a, 3, 3.0)?;
                let ty = entities::block_display_type();
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let count = displays_of_block(&s, ty, &name).len();
                        (cmp.holds(count, n) && health(&s).is_none()).then_some(count)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match (found, health(&s)) {
                    (Some(c), _) => Outcome::Pass(format!("{c} display(s) of {name}")),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => Outcome::Fail(format!("{} display(s) of {name}, wanted {} {n}", displays_of_block(&s, ty, &name).len(), cmp.name())),
                })
            }
            "expect_display_state" => {
                // expect_display_state <block[key=value,...]> <cmp> <n> [timeout] (plan 18): the
                // number of live block displays whose decoded state is that block with at least
                // the given properties (from the server's own block tables).
                let usage = "expect_display_state <block[key=value,...]> <cmp> <n> [timeout]";
                let spec = StateSpec::parse(a.first().ok_or(usage)?)?;
                let cmp = Cmp::parse(a.get(1).ok_or(usage)?)?;
                let n: usize = a.get(2).ok_or(usage)?.parse().map_err(|_| "bad count")?;
                let t = Self::timeout_arg(&a, 3, 3.0)?;
                let ty = entities::block_display_type();
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let count = displays_of_state(&s, ty, &spec).len();
                        (cmp.holds(count, n) && health(&s).is_none()).then_some(count)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match (found, health(&s)) {
                    (Some(c), _) => Outcome::Pass(format!("{c} display(s) of {}", a.first().map_or("", |v| v.as_str()))),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => {
                        let of_block: Vec<String> = displays_of_block(&s, ty, &spec.name)
                            .iter()
                            .take(12)
                            .map(|e| state_string(e.block_state.unwrap_or(0)))
                            .collect();
                        Outcome::Fail(format!(
                            "{} display(s) of {}, wanted {} {n}; displays of {}: {}",
                            displays_of_state(&s, ty, &spec).len(),
                            a.first().map_or("", |v| v.as_str()),
                            cmp.name(),
                            spec.name,
                            of_block.join(" ")
                        ))
                    }
                })
            }
            "edit_sign" => {
                // edit_sign <x y z> <front|back> "<l1|l2|l3|l4>" (plan 18): right-clicks the sign
                // with the hand as it is (it must be empty: the click opens the editor and makes
                // this player its editor), then sends the sign update packet for that side.
                let usage = "edit_sign <x y z> <front|back> \"<l1|l2|l3|l4>\"";
                let (b, n) = self.block_arg(&a, 0)?;
                let front = match a.get(n).map(String::as_str) {
                    Some("front") => true,
                    Some("back") => false,
                    _ => return Err(usage.into()),
                };
                let text = a.get(n + 1).ok_or(usage)?;
                let parts: Vec<&str> = text.split('|').collect();
                let line = |i: usize| parts.get(i).copied().unwrap_or("");
                bot.use_on(b, 1, None, false).await?;
                tokio::time::sleep(Duration::from_millis(250)).await;
                bot.update_sign(b, front, [line(0), line(1), line(2), line(3)]).await?;
                Ok(Outcome::Ok)
            }
            "expect_text" => {
                // expect_text <cmp> <n> "<l1|l2|..>|*" [light:<cond>] [timeout] (plan 18): the
                // number of live text displays that are not fluid quads whose plain text, split
                // into trimmed lines without the trailing empty ones, is the given one.
                let usage = "expect_text <cmp> <n> \"<l1|l2|..>|*\" [light:<cond>] [timeout]";
                let cmp = Cmp::parse(a.first().ok_or(usage)?)?;
                let n: usize = a.get(1).ok_or(usage)?.parse().map_err(|_| "bad count")?;
                let want = a.get(2).ok_or(usage)?.clone();
                let light = a.iter().skip(3).find_map(|t| t.strip_prefix("light:")).map(LightCond::parse).transpose()?;
                let t = a.iter().skip(3).find(|v| !v.starts_with("light:")).map_or(Ok(Duration::from_secs(3)), |v| parse_duration(v))?;
                let count_of = |s: &State| -> usize {
                    texts(s)
                        .into_iter()
                        .filter(|(_, c)| want == "*" || c.joined() == want)
                        .filter(|(e, _)| light.as_ref().is_none_or(|l| l.holds(e.light())))
                        .count()
                };
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let count = count_of(&s);
                        (cmp.holds(count, n) && health(&s).is_none()).then_some(count)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match (found, health(&s)) {
                    (Some(c), _) => Outcome::Pass(format!("{c} text display(s) \"{want}\"")),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => Outcome::Fail(format!(
                        "{} text display(s) \"{want}\", wanted {} {n}; texts: {}",
                        count_of(&s),
                        cmp.name(),
                        describe_texts(&s)
                    )),
                })
            }
            "expect_text_color" => {
                // expect_text_color <#RRGGBB> <cmp> <n> [text=<l1|l2..>] [timeout] (plan 18): the
                // number of text displays (not quads) whose root colour is the given one.
                let usage = "expect_text_color <#RRGGBB> <cmp> <n> [text=<l1|..>] [timeout]";
                let colour = a.first().ok_or(usage)?.to_ascii_uppercase();
                let cmp = Cmp::parse(a.get(1).ok_or(usage)?)?;
                let n: usize = a.get(2).ok_or(usage)?.parse().map_err(|_| "bad count")?;
                let want = a.iter().skip(3).find_map(|t| t.strip_prefix("text=")).map(str::to_owned);
                let t = a.iter().skip(3).find(|v| !v.starts_with("text=")).map_or(Ok(Duration::from_secs(3)), |v| parse_duration(v))?;
                let count_of = |s: &State| -> usize {
                    texts(s)
                        .into_iter()
                        .filter(|(_, c)| want.as_ref().is_none_or(|w| c.joined() == *w))
                        .filter(|(_, c)| c.color.as_ref().is_some_and(|k| k.to_ascii_uppercase() == colour))
                        .count()
                };
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let count = count_of(&s);
                        (cmp.holds(count, n) && health(&s).is_none()).then_some(count)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match (found, health(&s)) {
                    (Some(c), _) => Outcome::Pass(format!("{c} text display(s) in {colour}")),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => Outcome::Fail(format!(
                        "{} text display(s) in {colour}, wanted {} {n}; texts: {}",
                        count_of(&s),
                        cmp.name(),
                        describe_texts(&s)
                    )),
                })
            }
            "expect_display_rotation" => {
                // expect_display_rotation <qx> <qy> <qz> <qw> [tol] [text=<l1|..>] [timeout]
                // (plan 18): a live display has this left rotation (q and -q are the same turn);
                // with text=, a text display with that text.
                let usage = "expect_display_rotation <qx> <qy> <qz> <qw> [tol] [text=<l1|..>] [timeout]";
                let mut q = [0f32; 4];
                for (i, slot) in q.iter_mut().enumerate() {
                    *slot = a.get(i).ok_or(usage)?.parse().map_err(|_| usage)?;
                }
                let rest: Vec<&String> = a.iter().skip(4).collect();
                let want = rest.iter().find_map(|t| t.strip_prefix("text=")).map(str::to_owned);
                let plain: Vec<&&String> = rest.iter().filter(|t| !t.starts_with("text=")).collect();
                let (tol, t) = match plain.as_slice() {
                    [] => (1e-4, Duration::from_secs(3)),
                    [x] if !x.ends_with('s') && !x.ends_with('t') => (x.parse().map_err(|_| "bad tol")?, Duration::from_secs(3)),
                    [x] => (1e-4, parse_duration(x)?),
                    [x, y, ..] => (x.parse().map_err(|_| "bad tol")?, parse_duration(y)?),
                };
                let same = |r: [f32; 4]| {
                    let d1 = r.iter().zip(q).all(|(a, b)| (a - b).abs() <= tol);
                    let d2 = r.iter().zip(q).all(|(a, b)| (a + b).abs() <= tol);
                    d1 || d2
                };
                let check = |s: &State| -> Result<String, String> {
                    let cands: Vec<(i32, [f32; 4], String)> = match &want {
                        Some(w) => texts(s)
                            .into_iter()
                            .filter(|(_, c)| c.joined() == *w)
                            .map(|(e, c)| (e.id, e.rotation_or_default(), c.joined()))
                            .collect(),
                        None => s
                            .entities
                            .values()
                            .filter(|e| !e.removed && (e.ty == entities::block_display_type() || e.ty == entities::text_display_type()))
                            .map(|e| (e.id, e.rotation_or_default(), String::new()))
                            .collect(),
                    };
                    match cands.iter().find(|c| same(c.1)) {
                        Some(c) => Ok(format!("#{} rotation {:?}", c.0, c.1)),
                        None => Err(format!(
                            "no display with rotation {q:?} (tol {tol}); seen: {:?}",
                            cands.iter().take(12).map(|c| (c.0, c.1, c.2.clone())).collect::<Vec<_>>()
                        )),
                    }
                };
                let found = self.poll(t, |c| check(&lock(&c.bot.state)).ok()).await;
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail(check(&lock(&self.bot.state)).err().unwrap_or_default()),
                })
            }
            "expect_text_at" => {
                // expect_text_at "<l1|..>" @<block> <px> <py> <pz> <sx> <sy> [tol=0.002] [timeout]
                // (plan 18): a text display with that text is anchored at the block-local point p
                // of the single block display of <block> (its minimum corner plus p times its
                // box size) and has the scale (sx, sy) times that size. Both previews draw a
                // block by its display, so the numbers are the vanilla ones of plan 18 3.6.2.
                let usage = "expect_text_at \"<l1|..>\" @<block> <px> <py> <pz> <sx> <sy> [tol=0.002] [timeout]";
                let want = a.first().ok_or(usage)?.clone();
                let block = a.get(1).and_then(|b| b.strip_prefix('@')).ok_or(usage)?.to_owned();
                let mut v = [0f64; 5];
                for (i, slot) in v.iter_mut().enumerate() {
                    *slot = a.get(2 + i).ok_or(usage)?.parse().map_err(|_| usage)?;
                }
                let tol: f64 = a.iter().find_map(|t| t.strip_prefix("tol=")).map_or(Ok(0.002), |t| t.parse().map_err(|_| "bad tol"))?;
                let t = a.iter().skip(7).find(|x| !x.starts_with("tol=")).map_or(Ok(Duration::from_secs(3)), |x| parse_duration(x))?;
                let check = |s: &State| -> Result<String, String> {
                    let refs = displays_of_block(s, entities::block_display_type(), &block);
                    let [r] = refs.as_slice() else {
                        return Err(format!("{} displays of {block}, expected one as the reference", refs.len()));
                    };
                    let m = r.min_corner();
                    let bs = r.scale_or_default();
                    let at = [
                        m[0] + v[0] * f64::from(bs[0]),
                        m[1] + v[1] * f64::from(bs[1]),
                        m[2] + v[2] * f64::from(bs[2]),
                    ];
                    let sc = [v[3] * f64::from(bs[0]), v[4] * f64::from(bs[1])];
                    let mut seen = Vec::new();
                    for (e, c) in texts(s) {
                        if c.joined() != want {
                            continue;
                        }
                        let p = e.min_corner();
                        let es = e.scale_or_default();
                        let ok = p.iter().zip(at).all(|(g, w)| (g - w).abs() <= tol)
                            && (f64::from(es[0]) - sc[0]).abs() <= tol
                            && (f64::from(es[1]) - sc[1]).abs() <= tol;
                        let desc = format!("#{} at {:.4} {:.4} {:.4} scale {:.4} {:.4}", e.id, p[0], p[1], p[2], es[0], es[1]);
                        if ok {
                            return Ok(desc);
                        }
                        seen.push(desc);
                    }
                    Err(format!(
                        "no text \"{want}\" at {:.4} {:.4} {:.4} scale {:.4} {:.4} (tol {tol}); seen: {seen:?}",
                        at[0], at[1], at[2], sc[0], sc[1]
                    ))
                };
                let found = self.poll(t, |c| check(&lock(&c.bot.state)).ok()).await;
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail(check(&lock(&self.bot.state)).err().unwrap_or_default()),
                })
            }
            "expect_item_display" => {
                // expect_item_display <item|*> <cmp> <n> [timeout] (plan 18): the number of live
                // item displays showing <item>.
                let usage = "expect_item_display <item|*> <cmp> <n> [timeout]";
                let name = a.first().ok_or(usage)?.clone();
                let cmp = Cmp::parse(a.get(1).ok_or(usage)?)?;
                let n: usize = a.get(2).ok_or(usage)?.parse().map_err(|_| "bad count")?;
                let t = Self::timeout_arg(&a, 3, 3.0)?;
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let count = item_displays(&s, &name).len();
                        (cmp.holds(count, n) && health(&s).is_none()).then_some(count)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match (found, health(&s)) {
                    (Some(c), _) => Outcome::Pass(format!("{c} item display(s) of {name}")),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => Outcome::Fail(format!(
                        "{} item display(s) of {name}, wanted {} {n}; items: {}",
                        item_displays(&s, &name).len(),
                        cmp.name(),
                        describe_items(&s)
                    )),
                })
            }
            "expect_item_component" => {
                // expect_item_component <item> <profile|banner_patterns|pot_decorations|context>
                // "<text>" [timeout] (plan 18): a live item display of <item> whose component
                // reads as <text> (profile: the name; banner_patterns: pattern/dye,...;
                // pot_decorations: back,left,right,front with - for none; context: the display
                // context ordinal).
                let usage = "expect_item_component <item> <profile|banner_patterns|pot_decorations|context> \"<text>\" [timeout]";
                let name = a.first().ok_or(usage)?.clone();
                let comp = a.get(1).ok_or(usage)?.clone();
                let want = a.get(2).ok_or(usage)?.clone();
                let t = Self::timeout_arg(&a, 3, 3.0)?;
                let read = move |e: &TrackedEntity| -> Option<String> {
                    let item = e.item.as_ref()?;
                    match comp.as_str() {
                        "profile" => crate::items::profile_text(item.component(73)?),
                        "banner_patterns" => crate::items::banner_patterns_text(item.component(75)?),
                        "pot_decorations" => crate::items::pot_decorations_text(item.component(77)?),
                        "context" => Some(e.item_context.unwrap_or(0).to_string()),
                        _ => None,
                    }
                };
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        item_displays(&s, &name).into_iter().find_map(|e| read(e).filter(|v| *v == want))
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match found {
                    Some(v) => Outcome::Pass(format!("{name}: {} = {v}", a.get(1).map_or("", |x| x.as_str()))),
                    None => {
                        let seen: Vec<String> = item_displays(&s, &name).into_iter().map(|e| format!("{:?}", read(e))).collect();
                        Outcome::Fail(format!("no {name} with {} \"{want}\"; seen: {seen:?}", a.get(1).map_or("", |x| x.as_str())))
                    }
                })
            }
            "expect_item_at" => {
                // expect_item_at <item> @<block> <px> <py> <pz> <qx> <qy> <qz> <qw> <s> [tol=0.002]
                // [timeout] (plan 18): an item display of <item> anchored at the block-local
                // point p of the reference: the single block display of <block>, its minimum
                // corner plus p times its box size (p may lie outside it); left rotation q (or
                // -q, within 1e-4) and scale s times the box size.
                let usage = "expect_item_at <item> @<block> <px> <py> <pz> <qx> <qy> <qz> <qw> <s> [tol=0.002] [timeout]";
                let name = a.first().ok_or(usage)?.clone();
                let block = a.get(1).and_then(|b| b.strip_prefix('@')).ok_or(usage)?.to_owned();
                let mut v = [0f64; 8];
                for (i, slot) in v.iter_mut().enumerate() {
                    *slot = a.get(2 + i).ok_or(usage)?.parse().map_err(|_| usage)?;
                }
                let tol: f64 = a.iter().find_map(|t| t.strip_prefix("tol=")).map_or(Ok(0.002), |t| t.parse().map_err(|_| "bad tol"))?;
                let t = a.iter().skip(10).find(|x| !x.starts_with("tol=")).map_or(Ok(Duration::from_secs(3)), |x| parse_duration(x))?;
                let q = [v[3] as f32, v[4] as f32, v[5] as f32, v[6] as f32];
                let check = |s: &State| -> Result<String, String> {
                    let refs = displays_of_block(s, entities::block_display_type(), &block);
                    let [r] = refs.as_slice() else {
                        return Err(format!("{} displays of {block}, expected one as the reference", refs.len()));
                    };
                    let m = r.min_corner();
                    let bs = r.scale_or_default();
                    let at = [m[0] + v[0] * f64::from(bs[0]), m[1] + v[1] * f64::from(bs[1]), m[2] + v[2] * f64::from(bs[2])];
                    let size = v[7] * f64::from(bs[0]);
                    let mut seen = Vec::new();
                    for e in item_displays(s, &name) {
                        let p = e.min_corner();
                        let es = e.scale_or_default();
                        let r = e.rotation_or_default();
                        let rot_ok = r.iter().zip(q).all(|(a, b)| (a - b).abs() <= 1e-4) || r.iter().zip(q).all(|(a, b)| (a + b).abs() <= 1e-4);
                        let ok = rot_ok && p.iter().zip(at).all(|(g, w)| (g - w).abs() <= tol) && (f64::from(es[0]) - size).abs() <= tol;
                        let desc = format!("#{} at {:.4} {:.4} {:.4} rot {:?} scale {:.4}", e.id, p[0], p[1], p[2], r, es[0]);
                        if ok {
                            return Ok(desc);
                        }
                        seen.push(desc);
                    }
                    Err(format!("no {name} at {:.4} {:.4} {:.4} rot {q:?} scale {size:.4} (tol {tol}); seen: {seen:?}", at[0], at[1], at[2]))
                };
                let found = self.poll(t, |c| check(&lock(&c.bot.state)).ok()).await;
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail(check(&lock(&self.bot.state)).err().unwrap_or_default()),
                })
            }
            "expect_quad" => {
                // expect_quad <water|lava|AARRGGBB|*> <cmp> <n> [light:<cond>] [timeout] (plan 18):
                // the number of live fluid quads (text displays showing " " with a background) of
                // that colour. `water` / `lava` are the default colours with the client's face
                // shading (x1, x0.8, x0.6 on RGB); <cond> as in expect_display_light.
                let usage = "expect_quad <water|lava|AARRGGBB|*> <cmp> <n> [light:<cond>] [timeout]";
                let which = a.first().ok_or(usage)?.clone();
                let colours = QuadColours::parse(&which)?;
                let cmp = Cmp::parse(a.get(1).ok_or(usage)?)?;
                let n: usize = a.get(2).ok_or(usage)?.parse().map_err(|_| "bad count")?;
                let light = a.iter().skip(3).find_map(|t| t.strip_prefix("light:")).map(LightCond::parse).transpose()?;
                let t = a.iter().skip(3).find(|v| !v.starts_with("light:")).map_or(Ok(Duration::from_secs(3)), |v| parse_duration(v))?;
                let count_of = |s: &State| -> usize {
                    quads(s)
                        .into_iter()
                        .filter(|e| colours.holds(e.background))
                        .filter(|e| light.as_ref().is_none_or(|c| c.holds(e.light())))
                        .count()
                };
                let found = self
                    .poll(t, |c| {
                        let s = lock(&c.bot.state);
                        let count = count_of(&s);
                        (cmp.holds(count, n) && health(&s).is_none()).then_some(count)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match (found, health(&s)) {
                    (Some(c), _) => Outcome::Pass(format!("{c} quad(s) of {which}")),
                    (None, Some(problem)) => Outcome::Fail(problem),
                    (None, None) => {
                        let all: Vec<String> = quads(&s)
                            .iter()
                            .map(|e| format!("{:08X}@{:?}", e.background.map_or(0, |b| u32::from_ne_bytes(b.to_ne_bytes())), e.light()))
                            .collect();
                        Outcome::Fail(format!("{} quad(s) of {which}, wanted {} {n}; all quads: {all:?}", count_of(&s), cmp.name()))
                    }
                })
            }
            "expect_quad_box" => {
                // expect_quad_box <pos> <a> <b> <up|north|south|west|east> [tol=0.002] [timeout]
                // (plan 18): a live fluid quad faces <face>, is <a> wide and <b> high and has its
                // lower-left corner (seen from the side it faces) at <pos>.
                // <pos> may also be `@<block>:dx,dy,dz`: the minimum corner of the single block
                // display of <block> plus the offset (the miniature has no world coordinates of
                // its own).
                let usage = "expect_quad_box <pos|@block:dx,dy,dz> <a> <b> <face> [tol=0.002] [timeout]";
                let (want, used) = match a.first().and_then(|t| t.strip_prefix('@')) {
                    Some(spec) => {
                        let (name, off) = spec.split_once(':').ok_or(usage)?;
                        let o: Vec<f64> = off.split(',').filter_map(|t| t.parse().ok()).collect();
                        let [dx, dy, dz] = o.as_slice() else {
                            return Err(usage.into());
                        };
                        let s = lock(&self.bot.state);
                        let found = displays_of_block(&s, entities::block_display_type(), name);
                        let [e] = found.as_slice() else {
                            return Ok(Outcome::Fail(format!("{} displays of {name}, expected one as the reference", found.len())));
                        };
                        let m = e.min_corner();
                        (Vector3::new(m[0] + dx, m[1] + dy, m[2] + dz), 1)
                    }
                    None => self.pos_arg(&a, 0)?,
                };
                let wa: f64 = a.get(used).ok_or(usage)?.parse().map_err(|_| "bad width")?;
                let wb: f64 = a.get(used + 1).ok_or(usage)?.parse().map_err(|_| "bad height")?;
                let face = a.get(used + 2).ok_or(usage)?.clone();
                let normal: [f64; 3] = match face.as_str() {
                    "up" => [0.0, 1.0, 0.0],
                    "north" => [0.0, 0.0, -1.0],
                    "south" => [0.0, 0.0, 1.0],
                    "west" => [-1.0, 0.0, 0.0],
                    "east" => [1.0, 0.0, 0.0],
                    _ => return Err(usage.into()),
                };
                let tol: f64 = a.iter().find_map(|t| t.strip_prefix("tol=")).map_or(Ok(0.002), |t| t.parse().map_err(|_| "bad tol"))?;
                let t = a.iter().skip(used + 3).find(|v| !v.starts_with("tol=")).map_or(Ok(Duration::from_secs(3)), |v| parse_duration(v))?;
                let len = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                let near = |x: f64, y: f64| (x - y).abs() <= tol;
                let check = |s: &State| -> Result<String, String> {
                    let mut seen = Vec::new();
                    for e in quads(s) {
                        let (ll, right, up, n) = e.quad_rect();
                        let ok = n.iter().zip(normal).all(|(g, w)| (g - w).abs() < 1e-3)
                            && near(ll[0], want.x)
                            && near(ll[1], want.y)
                            && near(ll[2], want.z)
                            && near(len(right), wa)
                            && near(len(up), wb);
                        let desc = format!(
                            "#{} corner {:.4} {:.4} {:.4} size {:.4} x {:.4} normal {:?}",
                            e.id, ll[0], ll[1], ll[2], len(right), len(up), n.map(|c| (c * 1000.0).round() / 1000.0)
                        );
                        if ok {
                            return Ok(desc);
                        }
                        seen.push(desc);
                    }
                    Err(format!(
                        "no quad facing {face} at {:.4} {:.4} {:.4} of {wa} x {wb} (tol {tol}); quads: {seen:?}",
                        want.x, want.y, want.z
                    ))
                };
                let found = self.poll(t, |c| check(&lock(&c.bot.state)).ok()).await;
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail(check(&lock(&self.bot.state)).err().unwrap_or_default()),
                })
            }
            "expect_display_box" => {
                // expect_display_box <block> <sx> <sy> <sz> [tol=0.001] [timeout] (plan 18): every
                // live block display of <block> (at least one) has this scale (the size of its box).
                let usage = "expect_display_box <block> <sx> <sy> <sz> [tol=0.001] [timeout]";
                let spec = StateSpec::parse(a.first().ok_or(usage)?)?;
                let mut want = [0.0f32; 3];
                for (k, slot) in want.iter_mut().enumerate() {
                    *slot = a.get(1 + k).ok_or(usage)?.parse().map_err(|_| "bad size")?;
                }
                let tol: f32 = a.iter().find_map(|t| t.strip_prefix("tol=")).map_or(Ok(0.001), |t| t.parse().map_err(|_| "bad tol"))?;
                let t = a.iter().skip(4).find(|v| !v.starts_with("tol=")).map_or(Ok(Duration::from_secs(3)), |v| parse_duration(v))?;
                let ty = entities::block_display_type();
                let check = |s: &State| -> Result<usize, String> {
                    let all = displays_of_state(s, ty, &spec);
                    if all.is_empty() {
                        return Err(format!("no display of {}", spec.name));
                    }
                    for e in &all {
                        let sc = e.scale_or_default();
                        if sc.iter().zip(want.iter()).any(|(g, w)| (g - w).abs() > tol) {
                            return Err(format!("display #{} of {} has scale {:?}, wanted {:?} (tol {tol})", e.id, spec.name, sc, want));
                        }
                    }
                    Ok(all.len())
                };
                let found = self.poll(t, |c| check(&lock(&c.bot.state)).ok()).await;
                Ok(match found {
                    Some(n) => Outcome::Pass(format!("{n} display(s) of {} with scale {:?}", spec.name, want)),
                    None => Outcome::Fail(check(&lock(&self.bot.state)).err().unwrap_or_default()),
                })
            }
            "expect_display_pos" => {
                // expect_display_pos <block> <pos> [tol=0.002]: the single display of <block> has its
                // minimum corner (spawn position + translation) at <pos>.
                let usage = "expect_display_pos <block> <pos> [tol=0.002]";
                let name = a.first().ok_or(usage)?.clone();
                let (want, used) = self.pos_arg(&a, 1)?;
                let tol: f64 = a.get(1 + used).and_then(|t| t.strip_prefix("tol=")).map_or(Ok(0.002), |t| t.parse().map_err(|_| "bad tol"))?;
                let ty = entities::block_display_type();
                let check = |s: &State| -> Option<Result<String, String>> {
                    let found = displays_of_block(s, ty, &name);
                    let e = found.first()?;
                    if found.len() != 1 {
                        return Some(Err(format!("{} displays of {name}, expected one", found.len())));
                    }
                    let m = e.min_corner();
                    let ok = (m[0] - want.x).abs() <= tol && (m[1] - want.y).abs() <= tol && (m[2] - want.z).abs() <= tol;
                    let msg = format!("{name} min corner {:.4} {:.4} {:.4} (wanted {:.4} {:.4} {:.4})", m[0], m[1], m[2], want.x, want.y, want.z);
                    Some(if ok { Ok(msg) } else { Err(msg) })
                };
                let found = self
                    .poll(Duration::from_secs(3), |c| match check(&lock(&c.bot.state)) {
                        Some(Ok(m)) => Some(m),
                        _ => None,
                    })
                    .await;
                Ok(match found {
                    Some(m) => Outcome::Pass(m),
                    None => Outcome::Fail(match check(&lock(&self.bot.state)) {
                        Some(Ok(m)) | Some(Err(m)) => m,
                        None => format!("no display of {name}"),
                    }),
                })
            }
            "expect_display_offset" => {
                // expect_display_offset <blockA> <blockB> <dx> <dy> <dz> [tol=0.001]: the minimum
                // corner of the (single) display of B minus that of A, in outside blocks.
                let usage = "expect_display_offset <blockA> <blockB> <dx> <dy> <dz> [tol=0.001]";
                let (na, nb) = (a.first().ok_or(usage)?.clone(), a.get(1).ok_or(usage)?.clone());
                let mut d = [0.0f64; 3];
                for (k, slot) in d.iter_mut().enumerate() {
                    *slot = a.get(2 + k).ok_or(usage)?.parse().map_err(|_| "bad offset")?;
                }
                let tol: f64 = a.get(5).and_then(|t| t.strip_prefix("tol=")).map_or(Ok(0.001), |t| t.parse().map_err(|_| "bad tol"))?;
                let ty = entities::block_display_type();
                let found = self
                    .poll(Duration::from_secs(3), |c| {
                        let s = lock(&c.bot.state);
                        offset_between(&s, ty, &na, &nb, d, tol)
                    })
                    .await;
                let s = lock(&self.bot.state);
                Ok(match found {
                    Some(Ok(msg)) => Outcome::Pass(msg),
                    Some(Err(e)) => Outcome::Fail(e),
                    None => {
                        let got = match offset_between(&s, ty, &na, &nb, d, tol) {
                            Some(Ok(m)) | Some(Err(m)) => m,
                            None => "displays not found".into(),
                        };
                        Outcome::Fail(format!("offset {nb} - {na} is not {d:?} (tol {tol}): {got}"))
                    }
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

const ENTITIES_USAGE: &str = "expect_entities <type> <cmp> <n> [within <radius> of <pos>] [timeout]";

/// Comparison of an assertion (`==`, `!=`, `>=`, `<=`, `>`, `<`).
#[derive(Clone, Copy)]
enum Cmp {
    Eq,
    Ne,
    Ge,
    Le,
    Gt,
    Lt,
}

impl Cmp {
    fn parse(s: &str) -> Result<Self, String> {
        Ok(match s {
            "==" | "=" | "eq" => Self::Eq,
            "!=" | "ne" => Self::Ne,
            ">=" | "ge" => Self::Ge,
            "<=" | "le" => Self::Le,
            ">" | "gt" => Self::Gt,
            "<" | "lt" => Self::Lt,
            other => return Err(format!("bad comparison '{other}' (== != >= <= > <)")),
        })
    }

    fn holds(self, got: usize, want: usize) -> bool {
        match self {
            Self::Eq => got == want,
            Self::Ne => got != want,
            Self::Ge => got >= want,
            Self::Le => got <= want,
            Self::Gt => got > want,
            Self::Lt => got < want,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Ge => ">=",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Lt => "<",
        }
    }
}

/// Position used for area tests: the drawn box's minimum corner for block displays, else the spawn position.
fn entity_point(e: &TrackedEntity) -> Vector3<f64> {
    if e.ty == entities::block_display_type() {
        let m = e.min_corner();
        Vector3::new(m[0], m[1], m[2])
    } else {
        e.pos
    }
}

fn live_entities(s: &State, ty: i32, area: Option<(f64, Vector3<f64>)>) -> Vec<&TrackedEntity> {
    s.entities
        .values()
        .filter(|e| e.ty == ty && !e.removed)
        .filter(|e| {
            area.is_none_or(|(r, c)| {
                let p = entity_point(e);
                ((p.x - c.x).powi(2) + (p.y - c.y).powi(2) + (p.z - c.z).powi(2)).sqrt() <= r
            })
        })
        .collect()
}

/// Problems that make every entity assertion fail: malformed packets, duplicate spawns.
fn health(s: &State) -> Option<String> {
    if let Some(e) = s.packet_errors.first() {
        return Some(format!("malformed packet: {e}"));
    }
    if let Some(id) = s.duplicate_spawns.first() {
        return Some(format!("block display {id} was spawned twice ({} duplicate spawn(s))", s.duplicate_spawns.len()));
    }
    None
}

/// The live fluid quads: text displays whose text is `" "` (plan 18).
fn quads(s: &State) -> Vec<&TrackedEntity> {
    let ty = entities::text_display_type();
    s.entities
        .values()
        .filter(|e| e.ty == ty && !e.removed && e.text.as_deref() == Some(&[0x08, 0x00, 0x01, 0x20][..]))
        .collect()
}

/// Live item displays of item `name` (any with `*`).
fn item_displays<'a>(s: &'a State, name: &str) -> Vec<&'a TrackedEntity> {
    let ty = entities::item_display_type();
    let want = if name == "*" { None } else { crate::items::item_id(name) };
    let mut v: Vec<&TrackedEntity> = s
        .entities
        .values()
        .filter(|e| e.ty == ty && !e.removed)
        .filter(|e| name == "*" || (want.is_some() && e.item.as_ref().map(|i| i.id) == want))
        .collect();
    v.sort_by_key(|e| e.id);
    v
}

/// A short list of the live item displays for a failure message.
fn describe_items(s: &State) -> String {
    let all: Vec<String> = item_displays(s, "*")
        .iter()
        .take(16)
        .map(|e| format!("#{} {}", e.id, e.item.as_ref().map_or("-".to_owned(), |i| crate::items::item_name(i.id))))
        .collect();
    format!("[{}]", all.join(", "))
}

/// Live text displays that are not fluid quads, with their decoded component.
fn texts(s: &State) -> Vec<(&TrackedEntity, crate::component::Component)> {
    let ty = entities::text_display_type();
    let mut v: Vec<(&TrackedEntity, crate::component::Component)> = s
        .entities
        .values()
        .filter(|e| e.ty == ty && !e.removed && e.text.as_deref() != Some(&[0x08, 0x00, 0x01, 0x20][..]))
        .filter_map(|e| Some((e, crate::component::decode(e.text.as_deref()?).ok()?)))
        .collect();
    v.sort_by_key(|(e, _)| e.id);
    v
}

/// A short list of the live texts for a failure message.
fn describe_texts(s: &State) -> String {
    let all: Vec<String> = texts(s)
        .iter()
        .take(16)
        .map(|(e, c)| format!("#{} \"{}\" {} {:?}", e.id, c.joined(), c.color.as_deref().unwrap_or("-"), e.light()))
        .collect();
    format!("[{}]", all.join(", "))
}

/// The colours `expect_quad` accepts.
enum QuadColours {
    Any,
    OneOf(Vec<u32>),
}

impl QuadColours {
    fn parse(t: &str) -> Result<Self, String> {
        // The client's flat face shading (`CardinalLighting.DEFAULT`): up 1.0, north/south 0.8,
        // west/east 0.6, applied by the plugin to the RGB of side quads.
        let shades = |argb: u32| -> Vec<u32> {
            [1.0f32, 0.8, 0.6]
                .iter()
                .map(|s| {
                    let ch = |shift: u32| ((((argb >> shift) & 0xFF) as f32 * s).round() as u32).min(255) << shift;
                    (argb & 0xFF00_0000) | ch(16) | ch(8) | ch(0)
                })
                .collect()
        };
        Ok(match t {
            "*" => Self::Any,
            "water" => Self::OneOf(shades(0xB42C_529E)),
            "lava" => Self::OneOf(shades(0xFFD4_5A12)),
            hex => Self::OneOf(vec![u32::from_str_radix(hex.trim_start_matches('#'), 16).map_err(|_| format!("bad colour '{hex}'"))?]),
        })
    }

    fn holds(&self, background: Option<i32>) -> bool {
        match (self, background) {
            (Self::Any, _) => true,
            (Self::OneOf(list), Some(b)) => list.contains(&u32::from_ne_bytes(b.to_ne_bytes())),
            (Self::OneOf(_), None) => false,
        }
    }
}

/// Condition on a display's brightness override (`expect_display_light`).
enum LightCond {
    Unset,
    Set,
    Block(Cmp, i32),
    Sky(Cmp, i32),
}

impl LightCond {
    fn parse(t: &str) -> Result<Self, String> {
        match t {
            "unset" => return Ok(Self::Unset),
            "set" => return Ok(Self::Set),
            _ => {}
        }
        let (field, rest) = if let Some(r) = t.strip_prefix("block") {
            (0, r)
        } else if let Some(r) = t.strip_prefix("sky") {
            (1, r)
        } else {
            return Err(format!("bad light condition '{t}'"));
        };
        let split = rest.find(|c: char| c.is_ascii_digit()).ok_or(format!("bad light condition '{t}'"))?;
        let (op, k) = rest.split_at(split);
        let cmp = Cmp::parse(op)?;
        let k: i32 = k.parse().map_err(|_| format!("bad light level in '{t}'"))?;
        Ok(if field == 0 { Self::Block(cmp, k) } else { Self::Sky(cmp, k) })
    }

    fn holds(&self, light: Option<(i32, i32)>) -> bool {
        let as_usize = |v: i32| usize::try_from(v.max(0)).unwrap_or(0);
        match (self, light) {
            (Self::Unset, l) => l.is_none(),
            (Self::Set, l) => l.is_some(),
            (Self::Block(c, k), Some((b, _))) => c.holds(as_usize(b), as_usize(*k)),
            (Self::Sky(c, k), Some((_, s))) => c.holds(as_usize(s), as_usize(*k)),
            (_, None) => false,
        }
    }
}

fn displays_with_scale(s: &State, ty: i32, v: f32, tol: f32) -> usize {
    s.entities
        .values()
        .filter(|e| e.ty == ty && e.scale_or_default().iter().all(|c| (c - v).abs() <= tol))
        .count()
}

/// A block name with optional required properties: `chest[type=left,facing=east]` (plan 18).
struct StateSpec {
    name: String,
    props: Vec<(String, String)>,
}

impl StateSpec {
    fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.strip_prefix("minecraft:").unwrap_or(raw);
        let Some((name, rest)) = raw.split_once('[') else {
            return Ok(Self { name: raw.to_owned(), props: Vec::new() });
        };
        let body = rest.strip_suffix(']').ok_or_else(|| format!("'{raw}': missing ]"))?;
        let mut props = Vec::new();
        for kv in body.split(',').filter(|p| !p.is_empty()) {
            let (k, v) = kv.split_once('=').ok_or_else(|| format!("'{kv}' is not key=value"))?;
            props.push((k.trim().to_owned(), v.trim().to_owned()));
        }
        Ok(Self { name: name.to_owned(), props })
    }
}

/// `(key, value)` pairs of a block state from the server's tables.
fn state_props(state: i32) -> Option<(&'static str, Vec<(&'static str, &'static str)>)> {
    let id = pumpkin_data::BlockStateId::new(u16::try_from(state).ok()?)?;
    let block = pumpkin_data::Block::from_state_id(id);
    let props = block
        .properties(id)
        .map(|p| p.to_props().into_iter().map(|q| (q.key_str(), q.value_str())).collect())
        .unwrap_or_default();
    Some((block.name, props))
}

/// `name[k=v,...]` of a state id (failure messages).
pub(crate) fn state_string(state: i32) -> String {
    match state_props(state) {
        Some((name, props)) if props.is_empty() => name.to_owned(),
        Some((name, props)) => {
            let p: Vec<String> = props.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("{name}[{}]", p.join(","))
        }
        None => format!("state#{state}"),
    }
}

fn displays_of_state<'a>(s: &'a State, ty: i32, spec: &StateSpec) -> Vec<&'a TrackedEntity> {
    s.entities
        .values()
        .filter(|e| e.ty == ty)
        .filter(|e| {
            let Some((name, props)) = e.block_state.and_then(state_props) else {
                return false;
            };
            name == spec.name && spec.props.iter().all(|(k, v)| props.iter().any(|(pk, pv)| pk == k && pv == v))
        })
        .collect()
}

fn displays_of_block<'a>(s: &'a State, ty: i32, name: &str) -> Vec<&'a TrackedEntity> {
    let want = name.strip_prefix("minecraft:").unwrap_or(name);
    s.entities
        .values()
        .filter(|e| e.ty == ty)
        .filter(|e| {
            e.block_state
                .and_then(|b| u16::try_from(b).ok())
                .and_then(pumpkin_data::BlockStateId::new)
                .is_some_and(|id| pumpkin_data::Block::from_state_id(id).name == want)
        })
        .collect()
}

fn offset_between(s: &State, ty: i32, na: &str, nb: &str, want: [f64; 3], tol: f64) -> Option<Result<String, String>> {
    let (da, db) = (displays_of_block(s, ty, na), displays_of_block(s, ty, nb));
    let (ea, eb) = (da.first()?, db.first()?);
    if da.len() != 1 || db.len() != 1 {
        return Some(Err(format!("expected one display of {na} and one of {nb}, found {} and {}", da.len(), db.len())));
    }
    let (ma, mb) = (ea.min_corner(), eb.min_corner());
    let got = [mb[0] - ma[0], mb[1] - ma[1], mb[2] - ma[2]];
    let ok = got.iter().zip(want).all(|(g, w)| (g - w).abs() <= tol);
    let msg = format!("{nb} - {na} = {:.4} {:.4} {:.4}", got[0], got[1], got[2]);
    Some(if ok { Ok(msg) } else { Err(msg) })
}
