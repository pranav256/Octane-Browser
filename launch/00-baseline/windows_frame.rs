pub const MAX: usize = 256;
pub const FRAME: usize = 9 + MAX;
pub const OK: u8 = 0;

pub fn frame(op: u8, id: u32, bytes: &[u8]) -> [u8; FRAME] {
    assert!(bytes.len() <= MAX);
    let mut out = [0; FRAME];
    out[0] = op;
    out[1..5].copy_from_slice(&id.to_le_bytes());
    out[5..9].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    out[9..9 + bytes.len()].copy_from_slice(bytes);
    out
}
