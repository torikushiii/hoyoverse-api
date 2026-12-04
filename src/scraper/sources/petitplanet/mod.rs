use std::sync::Arc;

use crate::games::Game;
use crate::global::Global;
use crate::scraper::store::{StoreOptions, store_codes};

use super::crimson_witch;

const CRIMSON_WITCH_URL: &str = "https://www.crimsonwitch.com/codes/Petit_Planet";

pub mod game8;

#[tracing::instrument(name = "petitplanet", skip_all)]
pub async fn scrape_and_store(global: &Arc<Global>) -> anyhow::Result<()> {
    let (game8_result, crimson_witch_result) = tokio::join!(
        game8::scrape(global),
        crimson_witch::scrape(&global.http_client, CRIMSON_WITCH_URL),
    );

    store_codes(
        global,
        Game::PetitPlanet,
        vec![
            ("game8", game8_result),
            ("crimson_witch", crimson_witch_result),
        ],
        StoreOptions {
            uppercase: true,
            validate: false,
            sync_active: true,
        },
    )
    .await
}
