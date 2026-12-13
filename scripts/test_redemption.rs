//! Standalone test for the HoYoverse redemption API.
//!
//! Reads credentials from config.toml and redeems a code against the live API,
//! printing the raw response and its interpretation.
//!
//! Run with: cargo run --bin test-redemption -- <game> <code>
//! Example:  cargo run --bin test-redemption -- genshin GENSHINGIFT

use hoyoverse_api::config::ValidatorConfig;
use hoyoverse_api::games::Game;
use hoyoverse_api::validator::hoyoverse_api::redeem_code;
use serde::Deserialize;

#[derive(Deserialize)]
struct Config {
    validator: ValidatorConfig,
}

fn interpret(retcode: i32) -> &'static str {
    match retcode {
        0 => "success — code redeemed",
        -2017 | -2018 => "already redeemed (code is active)",
        -2021 | -2011 => "game level too low (code is active)",
        -2001 => "expired",
        -1065 | -2003 | -2004 | -2014 => "invalid / does not exist",
        -2006 => "max usage limit reached (invalid)",
        -2016 => "rate limited (cooldown)",
        -1071 => "invalid cookies",
        -1073 => "no game account bound to this HoYoLab account",
        -1075 => "no character on this server",
        _ => "unknown",
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("Usage: {} <game> <code>", args[0]);
        eprintln!("Games: genshin, starrail, zenless, themis, petitplanet");
        std::process::exit(1);
    }

    let slug = args[1].to_lowercase();
    let code = args[2].to_uppercase();

    let config_str = std::fs::read_to_string("config.toml")
        .map_err(|_| anyhow::anyhow!("config.toml not found — run from project root"))?;
    let config: Config = toml::from_str(&config_str)?;

    let game = Game::from_slug(&slug)
        .ok_or_else(|| anyhow::anyhow!("unknown game '{slug}'"))?;
    let endpoint = game
        .redeem_endpoint()
        .ok_or_else(|| anyhow::anyhow!("no redeem endpoint configured for '{slug}'"))?;
    let creds = config
        .validator
        .game_config(game)
        .ok_or_else(|| anyhow::anyhow!("no validator for '{slug}'"))?;

    if creds.cookie.is_empty() || creds.uid.is_empty() {
        anyhow::bail!("cookie or uid is empty for [validator.{slug}] in config.toml");
    }

    println!("Game:     {}", game.display_name());
    println!("Code:     {code}");
    println!("UID:      {}", creds.uid);
    println!("Region:   {}", creds.region);
    println!("Endpoint: {endpoint}");
    println!();

    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
        .build()?;

    let resp = redeem_code(&client, game, creds, &code).await?;

    println!("retcode: {}", resp.retcode);
    println!("message: {}", resp.message);
    println!("result:  {}", interpret(resp.retcode));

    if resp.is_credentials_error() {
        println!();
        println!(
            "Hint: check that cookie, uid, and region in config.toml are correct for this game."
        );
    }

    Ok(())
}
