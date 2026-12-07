//! Mounting: loading and checking the bitmap areas.

use super::*;

impl DerpFs {
    // ------------------------------------------------------------ mount

    /// Loads bitmap area s into memory and checks all blocks and the summary.
    pub(super) fn load_area(&mut self, s: usize, summary: u32) -> bool {
        let mut b = [0u8; BS];
        for i in 0..self.nb {
            let block = AREA0 + (s * self.nb + i) as u64;
            if self.read_blocks(block, &mut b).is_err() || !block_ok(&b, block, T_BITMAP) {
                return false;
            }
            self.area[s][i * BMB_BYTES..(i + 1) * BMB_BYTES].copy_from_slice(&b[HDR..]);
            self.area_crc[s][i * 4..i * 4 + 4].copy_from_slice(&b[4..8]);
        }
        crc32c(&self.area_crc[s]) == summary
    }

    /// Reads what only a writable mount needs.
    pub(super) fn load_bitmaps(&mut self, supers: &[Block; 2], max_blocks: u64) -> Result<()> {
        let bytes = self.nb * BMB_BYTES;
        self.bits = zeroed(bytes)?;
        self.area = [zeroed(bytes)?, zeroed(bytes)?];
        self.area_crc = [zeroed(self.nb * 4)?, zeroed(self.nb * 4)?];
        if !self.load_area(self.slot, self.summary) {
            return Err("damaged DerpFS volume (free space bitmap): mount read-only");
        }
        self.area_valid[self.slot] = true;
        let o = self.slot ^ 1;
        if super_valid(&supers[o], o, max_blocks)
            && rd64(&supers[o], 16) < self.generation
            && rd64(&supers[o], 48) == self.total
            && self.load_area(o, rd32(&supers[o], 100))
        {
            self.area_valid[o] = true;
        } else {
            // superseded or never written: rewrite it completely
            self.area[o].fill(0);
        }
        self.bits.copy_from_slice(&self.area[self.slot]);
        if !(0..self.fixed).all(|b| bit_get(&self.bits, b)) {
            return Err("damaged DerpFS volume (bitmap): mount read-only");
        }
        Ok(())
    }
}
