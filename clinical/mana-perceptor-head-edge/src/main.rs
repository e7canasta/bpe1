#![forbid(unsafe_code)]

use mana_perceptor_head_edge::HeadEdgePerceptor;

fn main() -> anyhow::Result<()> {
    mana_component::run::<HeadEdgePerceptor>()
}
