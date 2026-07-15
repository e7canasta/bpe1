// mana-perceptor-exit — Bed-exit perceptor daemon entry point.

#![forbid(unsafe_code)]

use mana_perceptor_exit::ExitPerceptor;

fn main() -> anyhow::Result<()> {
    mana_component::run::<ExitPerceptor>()
}
