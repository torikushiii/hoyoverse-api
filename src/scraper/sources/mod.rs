pub mod crimson_witch;
pub mod genshin;
pub mod honkai;
pub mod petitplanet;
pub mod starrail;
pub mod themis;
pub mod zenless;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCode {
    pub code: String,
    pub variants: Vec<String>,
    pub rewards: Vec<String>,
}
