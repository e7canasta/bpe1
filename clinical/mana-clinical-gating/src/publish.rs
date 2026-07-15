//! Publish a signal wire on the bus.
//!
//! Generic over `Sig: Pod + Zeroable` — clinical uses `ClinicalSignalV1`;
//! a future manufacture vertical provides its own signal type.

#![forbid(unsafe_code)]

use anyhow::Context;
use bytemuck::Pod;
use mana_bus::SlicePublisher;

/// Loan, copy, and send a signal wire.
pub fn publish_signal<Sig: Pod>(pub_: &SlicePublisher, wire: &Sig) -> anyhow::Result<()> {
    let mut sample = pub_
        .loan_slice(std::mem::size_of::<Sig>())
        .context("loan signal slice")?;
    sample
        .payload_mut()
        .copy_from_slice(bytemuck::bytes_of(wire));
    sample.send().context("send signal")?;
    Ok(())
}
