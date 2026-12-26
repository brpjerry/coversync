//! Tiny sample files for the tests of coversync-core and coversyncd.
// No test crate uses all of them.
#![allow(dead_code)]

use std::fs;
use std::path::Path;

/// A moment of silence, untagged.
pub const MP3: &[u8] = include_bytes!("../fixtures/silence.mp3");
pub const M4A: &[u8] = include_bytes!("../fixtures/silence.m4a");

/// An 8×6 PNG.
pub const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 8, 0, 0, 0, 6, 8, 2, 0,
    0, 0, 113, 103, 72, 172, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 56, 161, 161, 129, 21, 49,
    12, 164, 4, 0, 128, 247, 52, 129, 69, 202, 34, 253, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96,
    130,
];

pub fn mp3(path: &Path) {
    write(path, MP3);
}

pub fn m4a(path: &Path) {
    write(path, M4A);
}

/// A FLAC with these Vorbis comments (without any, it has no block for
/// them) and a few bytes standing for its audio, which lofty's writer needs.
pub fn flac(path: &Path, comments: &[&str]) {
    flac_with(path, comments, 0, 8);
}

/// As `flac`, with `audio` bytes and `icons` 32x32 file icons. FLAC allows one
/// icon: a file with two can be read, but not written.
pub fn flac_with(path: &Path, comments: &[&str], icons: usize, audio: usize) {
    // STREAMINFO: 4096-sample blocks, 44.1 kHz, stereo, 16 bits, no samples.
    let mut info = vec![0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0];
    info.extend(((44100u64 << 44) | (1 << 41) | (15 << 36)).to_be_bytes());
    info.extend([0; 16]);
    let mut blocks = vec![(0u8, info)];
    for _ in 0..icons {
        // PICTURE: type 1, MIME type, no description, size, depth, palette, data.
        let mut icon = Vec::new();
        icon.extend(1u32.to_be_bytes());
        icon.extend(9u32.to_be_bytes());
        icon.extend(b"image/png");
        for v in [0u32, 32, 32, 24, 0, 4] {
            icon.extend(v.to_be_bytes());
        }
        icon.extend([1, 2, 3, 4]);
        blocks.push((6, icon));
    }
    if !comments.is_empty() {
        let mut block = Vec::new();
        block.extend(9u32.to_le_bytes());
        block.extend(b"coversync");
        block.extend((comments.len() as u32).to_le_bytes());
        for c in comments {
            block.extend((c.len() as u32).to_le_bytes());
            block.extend(c.as_bytes());
        }
        blocks.push((4, block));
    }
    let mut b = b"fLaC".to_vec();
    let last = blocks.len() - 1;
    for (i, (kind, block)) in blocks.into_iter().enumerate() {
        b.push(if i == last { 0x80 | kind } else { kind });
        b.extend(&(block.len() as u32).to_be_bytes()[1..]);
        b.extend(block);
    }
    let pattern: Vec<u8> = (0..251).map(|i| i | 1).collect();
    b.extend(&pattern.repeat(audio / pattern.len() + 1)[..audio]);
    write(path, &b);
}

/// A mono 8 kHz WAV with this `data`: 16-bit samples, or 32-bit floats, which
/// FLAC can't hold.
pub fn wav(path: &Path, float: bool, data: &[u8]) {
    let (format, bits) = if float { (3u16, 32u16) } else { (1, 16) };
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((4 + 24 + 8 + data.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(format.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(8000u32.to_le_bytes());
    b.extend((8000 * u32::from(bits) / 8).to_le_bytes());
    b.extend((bits / 8).to_le_bytes());
    b.extend(bits.to_le_bytes());
    b.extend(b"data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    write(path, &b);
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}
