//! wiaj-bot: a scripted headless Minecraft Java client (protocol of Pumpkin f8a6960) for
//! World in a Jar integration tests. Usage:
//!
//!   wiaj-bot --scenario FILE [--host 127.0.0.1] [--port 25600] [--name WiajBot]
//!            [--console FIFO] [--server-log FILE] [--transcript FILE] [--report FILE] [-v]
//!
//! Exit code: 0 all assertions passed, 1 an assertion failed, 2 setup/connection error.

mod component;
mod entities;
mod items;
mod net;
mod scenario;

use std::process::ExitCode;
use std::sync::Arc;

fn usage() -> ExitCode {
    eprintln!(
        "usage: wiaj-bot --scenario FILE [--host H] [--port P] [--name N] [--console FIFO] \
         [--server-log FILE] [--transcript FILE] [--report FILE] [-v]"
    );
    ExitCode::from(2)
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut host = "127.0.0.1".to_string();
    let mut port: u16 = 25600;
    let mut name = "WiajBot".to_string();
    let mut scenario_path = None;
    let mut console = None;
    let mut server_log = None;
    let mut transcript_path = None;
    let mut report = None;
    let mut verbose = false;

    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--host" => host = args.next().unwrap_or(host),
            "--port" => port = args.next().and_then(|p| p.parse().ok()).unwrap_or(port),
            "--name" => name = args.next().unwrap_or(name),
            "--scenario" => scenario_path = args.next(),
            "--console" => console = args.next(),
            "--server-log" => server_log = args.next(),
            "--transcript" => transcript_path = args.next(),
            "--report" => report = args.next(),
            "-v" | "--verbose" => verbose = true,
            _ => return usage(),
        }
    }
    let Some(scenario_path) = scenario_path else { return usage() };
    let src = match std::fs::read_to_string(&scenario_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot read scenario {scenario_path}: {e}");
            return ExitCode::from(2);
        }
    };
    let steps = match scenario::parse(&src) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("scenario parse error: {e}");
            return ExitCode::from(2);
        }
    };

    let transcript = Arc::new(net::Transcript::new(transcript_path.as_deref(), verbose));
    let bot = match net::Bot::connect(&host, port, &name, transcript.clone()).await {
        Ok(b) => b,
        Err(e) => {
            transcript.log(&format!("JOIN FAILED: {e}"));
            println!("FAIL join {name} -> {host}:{port}: {e}");
            return ExitCode::from(2);
        }
    };
    {
        let s = net::lock(&bot.state);
        println!(
            "PASS join as {name} (entity {}, spawn {:.2} {:.2} {:.2})",
            s.entity_id, s.pos.x, s.pos.y, s.pos.z
        );
    }
    let mut ctx = scenario::Ctx::new(bot, host.clone(), port, console, server_log, report);
    let completed = ctx.run(&steps).await;
    println!(
        "SUMMARY {}: {} passed, {} failed{}",
        scenario_path,
        ctx.passed,
        ctx.failed,
        if completed { "" } else { " (stopped early)" }
    );
    if ctx.failed == 0 { ExitCode::SUCCESS } else { ExitCode::from(1) }
}
