use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use serde::Deserialize;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::config::GameValidatorConfig;
use crate::games::{Game, petitplanet};
use crate::global::Global;

// Rate limit: HoYoverse enforces ~5s between redemptions
const REDEEM_INTERVAL: Duration = Duration::from_secs(6);

pub struct RedeemGate {
    last_call: HashMap<Game, Mutex<Option<Instant>>>,
}

impl Default for RedeemGate {
    fn default() -> Self {
        Self {
            last_call: Game::ALL
                .into_iter()
                .map(|g| (g, Mutex::new(None)))
                .collect(),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct RedeemResponse {
    pub retcode: i32,
    pub message: String,
}

impl RedeemResponse {
    /// Code was successfully redeemed or already redeemed (still active).
    pub fn is_code_valid(&self) -> bool {
        // 0     = success
        // -2017 = already redeemed
        // -2018 = already redeemed (alt)
        // -2021 = game level too low (code is still valid)
        // -2011 = game level too low (alt)
        matches!(self.retcode, 0 | -2017 | -2018 | -2021 | -2011)
    }

    /// Code has expired.
    pub fn is_expired(&self) -> bool {
        // -2001 = code has expired
        self.retcode == -2001
    }

    /// Code is invalid / does not exist.
    pub fn is_invalid(&self) -> bool {
        // -1065 = invalid code
        // -2003 = incorrectly formatted
        // -2004 = invalid code
        // -2006 = max usage limit reached
        // -2014 = code not activated
        matches!(self.retcode, -1065 | -2003 | -2004 | -2006 | -2014)
    }

    /// Redemption is on cooldown (rate limited).
    pub fn is_cooldown(&self) -> bool {
        self.retcode == -2016
    }

    /// Credentials are invalid (expired cookie, wrong uid/region, no game account).
    pub fn is_credentials_error(&self) -> bool {
        // -1071 = invalid/expired cookies
        // -1073 = no game account bound to this HoYoLab account
        // -1075 = no character on this server
        matches!(self.retcode, -1071 | -1073 | -1075)
    }
}

/// Validate a redemption code against the HoYoverse API.
#[tracing::instrument(skip(global))]
pub async fn validate_code(
    global: &Arc<Global>,
    game: Game,
    code: &str,
) -> anyhow::Result<RedeemResponse> {
    let game_config = global
        .config
        .validator
        .game_config(game)
        .with_context(|| format!("{} has no redemption API", game.display_name()))?;

    let mut last_call = global.redeem_gate.last_call[&game].lock().await;
    if let Some(last) = *last_call {
        tokio::time::sleep_until(last + REDEEM_INTERVAL).await;
    }
    let resp = redeem_code(&global.http_client, game, game_config, code).await;
    *last_call = Some(Instant::now());
    drop(last_call);
    let resp = resp?;

    tracing::info!(
        code,
        retcode = resp.retcode,
        message = %resp.message,
        "validated code"
    );

    Ok(resp)
}

/// Send one live redemption. The validator handles cooldowns; the CLI sends just one request.
pub async fn redeem_code(
    client: &reqwest::Client,
    game: Game,
    config: &GameValidatorConfig,
    code: &str,
) -> anyhow::Result<RedeemResponse> {
    let endpoint = game
        .redeem_endpoint()
        .with_context(|| format!("validation not yet supported for {}", game.display_name()))?;
    let game_biz = game
        .game_biz()
        .with_context(|| format!("game_biz not configured for {}", game.display_name()))?;

    let req = if game == Game::PetitPlanet {
        client
            .post(endpoint)
            .header("Origin", petitplanet::ORIGIN)
            .header("Referer", format!("{}/", petitplanet::ORIGIN))
            .json(&serde_json::json!({
                "cdkey": code,
                "uid": config.uid,
                "region": config.region,
                "lang": "en",
                "game_biz": game_biz,
            }))
    } else {
        let timestamp = chrono::Utc::now().timestamp_millis().to_string();
        let mut params = vec![
            ("cdkey", code),
            ("uid", config.uid.as_str()),
            ("region", config.region.as_str()),
            ("lang", "en"),
            ("game_biz", game_biz),
            ("t", timestamp.as_str()),
        ];
        if game == Game::Genshin {
            params.push(("sLangKey", "en-us"));
        }
        let mut req = client.get(endpoint).query(&params);
        if game == Game::Themis {
            req = req.header("Referer", crate::games::themis::REFERER);
        }
        req
    };

    let resp = req.header("Cookie", &config.cookie).send().await?;
    if game == Game::PetitPlanet {
        let body = resp.json::<serde_json::Value>().await?;
        // A verification challenge can return retcode 0 without redeeming the code.
        if body["data"]["gee_test_param"]["should_pop_verify"] == true {
            anyhow::bail!("Petit Planet requires interactive verification");
        }
        return Ok(serde_json::from_value(body)?);
    }
    Ok(resp.json().await?)
}
