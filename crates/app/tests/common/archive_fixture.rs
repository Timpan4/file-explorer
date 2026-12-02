use std::io::Write as _;
use std::path::Path;

const MEMBERS: [(&str, &[u8]); 2] = [
    ("docs/readme.txt", b"Archive browsing example.\n"),
    ("license.txt", b"Test fixture.\n"),
];

#[derive(Clone, Copy)]
pub enum Format {
    Zip,
    Gzip,
    Zstd,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Self::Zip => "project.zip",
            Self::Gzip => "project.tar.gz",
            Self::Zstd => "project.tar.zst",
        }
    }

    pub fn write(self, directory: &Path) -> Vec<u8> {
        let bytes = match self {
            Self::Zip => zip(),
            Self::Gzip => gzip(&tar()),
            Self::Zstd => zstd(&tar()),
        };
        std::fs::write(directory.join(self.name()), &bytes).unwrap();
        bytes
    }
}

fn tar() -> Vec<u8> {
    let mut archive = Vec::new();
    for (name, data) in MEMBERS {
        let mut header = [0; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..124].copy_from_slice(b"0000000\x000000000\0");
        write!(&mut header[124..136], "{:011o}\0", data.len()).unwrap();
        header[136..148].copy_from_slice(b"14524770400\0");
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..265].copy_from_slice(b"ustar\x0000");
        let sum: u32 = header.iter().copied().map(u32::from).sum();
        write!(&mut header[148..156], "{sum:06o}\0 ").unwrap();
        archive.extend(header);
        archive.extend(data);
        archive.resize(archive.len().next_multiple_of(512), 0);
    }
    archive.resize(archive.len() + 1024, 0);
    archive
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
    let length = u16::try_from(data.len()).unwrap();
    // A final uncompressed Deflate block.
    bytes.push(1);
    bytes.extend(length.to_le_bytes());
    bytes.extend((!length).to_le_bytes());
    bytes.extend(data);
    bytes.extend(crc32(data).to_le_bytes());
    bytes.extend(u32::from(length).to_le_bytes());
    bytes
}

fn zstd(data: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0x28, 0xb5, 0x2f, 0xfd, 0x60];
    // Single-segment frame, two-byte content size with the specified 256 bias.
    bytes.extend(u16::try_from(data.len() - 256).unwrap().to_le_bytes());
    let last_raw_block = (u32::try_from(data.len()).unwrap() << 3) | 1;
    bytes.extend(&last_raw_block.to_le_bytes()[..3]);
    bytes.extend(data);
    bytes
}

fn zip() -> Vec<u8> {
    let mut archive = Vec::new();
    let mut central = Vec::new();
    for (name, data) in MEMBERS {
        let length = u32::try_from(data.len()).unwrap();
        let name_length = u16::try_from(name.len()).unwrap();
        let mut fields = Vec::new();
        // Extraction version, flags, stored compression, DOS time and date.
        fields.extend([20, 0, 0, 0, 0, 0, 0, 0, 110, 87]);
        fields.extend(crc32(data).to_le_bytes());
        fields.extend(length.to_le_bytes());
        fields.extend(length.to_le_bytes());
        fields.extend(name_length.to_le_bytes());

        central.extend(b"PK\x01\x02");
        central.extend([20, 0]);
        central.extend(&fields);
        central.extend([0; 12]); // Extra/comment lengths, disk and attributes.
        central.extend(u32::try_from(archive.len()).unwrap().to_le_bytes());
        central.extend(name.as_bytes());

        archive.extend(b"PK\x03\x04");
        archive.extend(fields);
        archive.extend([0, 0]); // Extra field length.
        archive.extend(name.as_bytes());
        archive.extend(data);
    }
    let offset = u32::try_from(archive.len()).unwrap();
    let central_length = u32::try_from(central.len()).unwrap();
    let count = u16::try_from(MEMBERS.len()).unwrap();
    archive.extend(central);
    archive.extend(b"PK\x05\x06");
    archive.extend([0; 4]); // Disk numbers.
    archive.extend(count.to_le_bytes());
    archive.extend(count.to_le_bytes());
    archive.extend(central_length.to_le_bytes());
    archive.extend(offset.to_le_bytes());
    archive.extend([0, 0]); // Comment length.
    archive
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let polynomial = if crc & 1 == 1 { 0xedb8_8320 } else { 0 };
            crc = (crc >> 1) ^ polynomial;
        }
    }
    !crc
}
