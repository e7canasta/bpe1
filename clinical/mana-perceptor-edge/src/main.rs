#![forbid(unsafe_code)]

use mana_perceptor_edge::EdgePerceptor;

fn main() -> anyhow::Result<()> {
    mana_component::run::<EdgePerceptor>()
}
