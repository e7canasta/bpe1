#![forbid(unsafe_code)]

use mana_perceptor_occupancy::OccupancyPerceptor;

fn main() -> anyhow::Result<()> {
    mana_component::run::<OccupancyPerceptor>()
}
