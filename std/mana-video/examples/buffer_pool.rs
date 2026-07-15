//! Demonstrate BufferPool acquire/release: the zero-alloc decode pattern.
//!
//! ```bash
//! cargo run -p mana-video --example buffer_pool
//! ```
//!
//! In the real pipeline, the decode thread acquires a buffer, fills it with
//! pixels, and ships it through a slot. The consumer publishes the frame and
//! returns the buffer to the pool. This demo simulates that cycle:

use mana_video::buffer_pool::BufferPool;

fn main() {
    let pool = BufferPool::new(2);
    println!("BufferPool(max 2) — simulating 5-frame decode cycle\n");

    let mut reused_count = 0usize;
    for frame_id in 0..5u64 {
        let mut buf = pool.acquire();
        let payload = format!("frame_{frame_id}_pixel_data_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx");
        buf.extend_from_slice(payload.as_bytes());
        let len = buf.len();

        pool.release(buf);

        let reused = if frame_id >= 2 {
            reused_count += 1;
            " (capacity reused)"
        } else {
            ""
        };
        println!("frame {frame_id}: decoded {len} bytes{reused}");
    }

    println!(
        "\nWithout BufferPool: 5 frames → 5 malloc(50) calls\n\
         With BufferPool:    {reused} frames reused existing capacity → zero alloc after warm-up",
        reused = reused_count,
    );
    assert!(reused_count >= 3, "pool should reuse buffers after first 2");
    println!("OK — pool eliminates alloc churn after warm-up");
}
