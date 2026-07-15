#![forbid(unsafe_code)]

use mana_perceptor_pose::PosePerceptor;

fn main() -> anyhow::Result<()> {
    mana_component::run::<PosePerceptor>()
}
