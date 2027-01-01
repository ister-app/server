//! Synthetic subtitle streams for tests: solid rectangles instead of pictures from a real disc.

/// Builds a synthetic PGS `.sup` byte stream.
pub(crate) struct PgsStreamBuilder {
    out: Vec<u8>,
    width: u16,
    height: u16,
}

impl PgsStreamBuilder {
    pub(crate) fn new(width: u16, height: u16) -> Self {
        Self { out: Vec::new(), width, height }
    }

    /// A display set showing a `w`x`h` rectangle of palette entry 1 at `x`,`y`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show(self, pts_ms: u32, x: u16, y: u16, w: u16, h: u16, yy: u8, cr: u8, cb: u8, alpha: u8) -> Self {
        self.show_fragmented(pts_ms, x, y, w, h, yy, cr, cb, alpha, 0x80, 1)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show_fragmented(
        mut self,
        pts_ms: u32,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        yy: u8,
        cr: u8,
        cb: u8,
        alpha: u8,
        composition_state: u8,
        ods_fragments: u32,
    ) -> Self {
        let mut pcs = Vec::with_capacity(19);
        pcs.extend_from_slice(&self.width.to_be_bytes());
        pcs.extend_from_slice(&self.height.to_be_bytes());
        pcs.extend_from_slice(&[0x10, 0, 0, composition_state, 0, 0, 1, 0, 0, 0, 0]);
        pcs.extend_from_slice(&x.to_be_bytes());
        pcs.extend_from_slice(&y.to_be_bytes());
        self.segment(0x16, pts_ms, &pcs);
        self.segment(0x14, pts_ms, &[0, 0, 1, yy, cr, cb, alpha]);

        let rle = rectangle_rle(w, h);
        let total = rle.len() as u32 + 4;
        let mut data = vec![0, 0, 0, 0, (total >> 16) as u8, (total >> 8) as u8, total as u8];
        data.extend_from_slice(&w.to_be_bytes());
        data.extend_from_slice(&h.to_be_bytes());
        data.extend_from_slice(&rle);
        if ods_fragments <= 1 {
            data[3] = 0xC0; // first and last
            self.segment(0x15, pts_ms, &data);
        } else {
            let split = 11 + rle.len() / 2;
            let mut head = data[..split].to_vec();
            head[3] = 0x80;
            self.segment(0x15, pts_ms, &head);
            let mut tail = vec![0, 0, 0, 0x40];
            tail.extend_from_slice(&data[split..]);
            self.segment(0x15, pts_ms, &tail);
        }
        self.segment(0x80, pts_ms, &[]);
        self
    }

    /// A display set with no objects: clears the screen.
    pub(crate) fn clear(mut self, pts_ms: u32) -> Self {
        let mut pcs = Vec::with_capacity(11);
        pcs.extend_from_slice(&self.width.to_be_bytes());
        pcs.extend_from_slice(&self.height.to_be_bytes());
        pcs.extend_from_slice(&[0x10, 0, 0, 0, 0, 0, 0]);
        self.segment(0x16, pts_ms, &pcs);
        self.segment(0x80, pts_ms, &[]);
        self
    }

    pub(crate) fn build(self) -> Vec<u8> {
        self.out
    }

    fn segment(&mut self, kind: u8, pts_ms: u32, payload: &[u8]) {
        self.out.extend_from_slice(b"PG");
        self.out.extend_from_slice(&(pts_ms * 90).to_be_bytes());
        self.out.extend_from_slice(&[0, 0, 0, 0, kind]);
        self.out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        self.out.extend_from_slice(payload);
    }
}

/// Every line: one run of `w` pixels of colour 1, then end-of-line.
fn rectangle_rle(w: u16, h: u16) -> Vec<u8> {
    let mut rle = Vec::new();
    for _ in 0..h {
        // 14-bit length + colour follows
        rle.extend_from_slice(&[0, 0xC0 | (w >> 8) as u8, w as u8, 1, 0, 0]);
    }
    rle
}

/// Builds a synthetic VobSub `.idx`/`.sub` pair. Every cue is a `w`x`h` picture area holding a
/// solid block of colour 1 with a transparent margin around it.
pub(crate) struct VobSubStreamBuilder {
    sub: Vec<u8>,
    idx: Vec<String>,
}

impl VobSubStreamBuilder {
    pub(crate) fn new(size: Option<&str>, palette: Option<&str>) -> Self {
        let mut idx = vec!["# VobSub index file, v7 (do not modify this line!)".to_string()];
        if let Some(size) = size {
            idx.push(format!("size: {size}"));
        }
        if let Some(palette) = palette {
            idx.push(format!("palette: {palette}"));
        }
        idx.push("id: en, index: 0".to_string());
        Self { sub: Vec::new(), idx }
    }

    /// - `margin`: transparent pixels on every side of the block (at least 16)
    /// - `stop_delay`: control-sequence delay of the stop command, 0 for "no stop command"
    /// - `packets`: number of PES packets to spread the SPU over
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn cue(mut self, timestamp_ms: u64, x: usize, y: usize, w: usize, h: usize, margin: usize, stop_delay: usize, packets: usize) -> Self {
        self.idx.push(format!(
            "timestamp: {:02}:{:02}:{:02}:{:03}, filepos: {:09x}",
            timestamp_ms / 3_600_000,
            timestamp_ms / 60_000 % 60,
            timestamp_ms / 1000 % 60,
            timestamp_ms % 1000,
            self.sub.len()
        ));
        let spu = spu(x, y, w, h, margin, stop_delay);
        let chunk = spu.len().div_ceil(packets);
        for part in spu.chunks(chunk) {
            self.pack(part);
        }
        self
    }

    pub(crate) fn idx_lines(&self) -> impl Iterator<Item = &str> {
        self.idx.iter().map(String::as_str)
    }

    pub(crate) fn sub_bytes(&self) -> &[u8] {
        &self.sub
    }

    fn pack(&mut self, part: &[u8]) {
        self.sub.extend_from_slice(&[0, 0, 1, 0xBA, 0x44, 0, 4, 0, 4, 1, 1, 0x89, 0xC3, 0xF8]);
        let length = 3 + 5 + 1 + part.len();
        self.sub.extend_from_slice(&[0, 0, 1, 0xBD, (length >> 8) as u8, length as u8, 0x81, 0x80, 5, 0x21, 0, 1, 0, 1, 0x20]);
        self.sub.extend_from_slice(part);
    }
}

fn spu(x: usize, y: usize, w: usize, h: usize, margin: usize, stop_delay: usize) -> Vec<u8> {
    let even = field(w, h, margin, 0);
    let odd = field(w, h, margin, 1);
    let even_offset = 4;
    let odd_offset = even_offset + even.len();
    let control = odd_offset + odd.len();
    let second = control + 4 + 3 + 3 + 7 + 5 + 1 + 1;

    let mut out = Vec::new();
    let total = if stop_delay > 0 { second + 6 } else { second };
    push_u16(&mut out, total);
    push_u16(&mut out, control);
    out.extend_from_slice(&even);
    out.extend_from_slice(&odd);

    push_u16(&mut out, 0); // delay
    push_u16(&mut out, if stop_delay > 0 { second } else { control });
    out.extend_from_slice(&[0x03, 0x00, 0x30]); // colour 1 -> disc palette entry 3, background entry 0
    out.extend_from_slice(&[0x04, 0x00, 0xF0]); // colour 1 opaque, the rest transparent
    let x2 = x + w - 1;
    let y2 = y + h - 1;
    out.extend_from_slice(&[
        0x05,
        (x >> 4) as u8,
        ((x & 0xF) << 4 | x2 >> 8) as u8,
        x2 as u8,
        (y >> 4) as u8,
        ((y & 0xF) << 4 | y2 >> 8) as u8,
        y2 as u8,
    ]);
    out.push(0x06);
    push_u16(&mut out, even_offset);
    push_u16(&mut out, odd_offset);
    out.push(0x01);
    out.push(0xFF);

    if stop_delay > 0 {
        push_u16(&mut out, stop_delay);
        push_u16(&mut out, second);
        out.push(0x02);
        out.push(0xFF);
    }
    out
}

fn field(w: usize, h: usize, margin: usize, first_row: usize) -> Vec<u8> {
    let mut nibbles = NibbleWriter { nibbles: Vec::new() };
    for row in (first_row..h).step_by(2) {
        if row >= margin && row < h - margin {
            nibbles.run(margin, 0);
            nibbles.run(w - 2 * margin, 1);
        }
        nibbles.to_end_of_line(0);
        nibbles.align();
    }
    nibbles.bytes()
}

fn push_u16(out: &mut Vec<u8>, value: usize) {
    out.push((value >> 8) as u8);
    out.push(value as u8);
}

struct NibbleWriter {
    nibbles: Vec<u8>,
}

impl NibbleWriter {
    /// 3-nibble run for lengths 16..63, 4 nibbles for 64..255.
    fn run(&mut self, length: usize, color: usize) {
        assert!((16..=255).contains(&length), "test builder only encodes runs of 16..255, got {length}");
        let v = length << 2 | color;
        if length > 63 {
            self.nibbles.push((v >> 12) as u8);
        }
        self.nibbles.extend_from_slice(&[(v >> 8 & 0xF) as u8, (v >> 4 & 0xF) as u8, (v & 0xF) as u8]);
    }

    fn to_end_of_line(&mut self, color: u8) {
        self.nibbles.extend_from_slice(&[0, 0, 0, color]);
    }

    fn align(&mut self) {
        if self.nibbles.len() % 2 != 0 {
            self.nibbles.push(0);
        }
    }

    fn bytes(&self) -> Vec<u8> {
        self.nibbles.chunks_exact(2).map(|pair| pair[0] << 4 | pair[1]).collect()
    }
}
