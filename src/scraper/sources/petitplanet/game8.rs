use crate::global::Global;
use regex::Regex;
use std::sync::{Arc, LazyLock};

const GAME8_URL: &str = "https://game8.co/games/Petit-Planet/archives/636577";
const ACTIVE_MARKER: &str = "All Active Redeem Codes";

static ROW_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<tr>\s*<td.*?>(.*?)</td>\s*<td.*?>(.*?)</td>").expect("invalid row regex")
});
static CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"value=['"]([^'"]+)['"]"#).expect("invalid code regex"));
static REWARD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<div class=['"]align['"]>(.*?)</div>"#).expect("invalid reward regex")
});
static QTY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)\s*[x×]\s*([\d,]+)$").expect("invalid quantity regex"));
static TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[^>]*>").expect("invalid tag regex"));

pub use crate::scraper::sources::ParsedCode;

#[tracing::instrument(skip(global))]
pub async fn scrape(global: &Arc<Global>) -> anyhow::Result<Vec<ParsedCode>> {
    let html = global
        .http_client
        .get(GAME8_URL)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

    let codes = parse_html(&html);

    tracing::info!(count = codes.len(), "scraped codes from game8");

    Ok(codes)
}

pub fn parse_html(html: &str) -> Vec<ParsedCode> {
    let Some(start) = html.find(ACTIVE_MARKER) else {
        return Vec::new();
    };
    let section = &html[start..];
    let active_html = match section.find("</table>") {
        Some(end) => &section[..end],
        None => section,
    };

    let mut results = Vec::new();

    for cap in ROW_RE.captures_iter(active_html) {
        let Some(code) = CODE_RE
            .captures(&cap[1])
            .map(|c| c[1].trim().to_uppercase())
        else {
            continue;
        };
        if code.is_empty() {
            continue;
        }

        let rewards = REWARD_RE
            .captures_iter(&cap[2])
            .filter_map(|r| parse_reward(&r[1]))
            .collect();

        results.push(ParsedCode {
            code,
            variants: Vec::new(),
            rewards,
        });
    }

    results.sort_by(|a, b| a.code.cmp(&b.code));
    results.dedup_by(|a, b| a.code == b.code);

    results
}

fn parse_reward(html: &str) -> Option<String> {
    let text = TAG_RE.replace_all(html, "");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }

    Some(match QTY_RE.captures(&text) {
        Some(c) => format!("{} ×{}", c[1].trim(), &c[2]),
        None => text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = r#"
<h3 class='a-header--3' id='hm_1'>All Active Redeem Codes</h3>
<table class='a-table ' style=''>
 <tr>
    <th  width="55%">Redeem Codes</th>
    <th width="45%">Rewards</th>
 </tr>
<tr>
    <td class="center"><div class='a-clipboard__container'>
  <input type='text' class='a-clipboard__textInput' value='PTPL1204' readonly>
</div>
<hr class="a-table__line">
   <b class='a-bold'>Date Added</b>: 11/1</td>
    <td><div class='align'><img src='x' class='a-img lazy' alt='Petit Planet - Curio Sea Whistle' width='30' height='30' /> Curio Sea Whistle x10</div></td>
</tr>
<tr>
    <td class="center"><div class='a-clipboard__container'>
  <input type='text' class='a-clipboard__textInput' value='cuptpl1204' readonly>
</div></td>
    <td><div class='align'><img src='x' /> Quartz x1</div>
      <div class='align'><img src='x' /> <a href='/x'>Lucasprout</a> ×1,000</div></td>
</tr>
</table>
<h3>Expired Redeem Codes</h3>
<table>
<tr>
    <td><input type='text' value='OLDCODE' readonly></td>
    <td><div class='align'>Dough x100</div></td>
</tr>
</table>
"#;

    #[test]
    fn parses_active_table_only() {
        let codes = parse_html(HTML);

        assert_eq!(
            codes,
            vec![
                ParsedCode {
                    code: "CUPTPL1204".to_string(),
                    variants: Vec::new(),
                    rewards: vec!["Quartz ×1".to_string(), "Lucasprout ×1,000".to_string()],
                },
                ParsedCode {
                    code: "PTPL1204".to_string(),
                    variants: Vec::new(),
                    rewards: vec!["Curio Sea Whistle ×10".to_string()],
                },
            ]
        );
    }

    #[test]
    fn missing_active_section_yields_nothing() {
        assert!(parse_html("<table><tr><td>value='X'</td><td></td></tr></table>").is_empty());
    }
}
