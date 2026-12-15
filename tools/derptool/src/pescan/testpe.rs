//! Builds small PE files for the tests: headers, one section at RVA 0x1000, imports and exports in it.

/// The file offset and RVA of the only section.
const RAW: u32 = 0x400;
const RVA: u32 = 0x1000;

pub struct Pe {
    pub machine: u16,
    pub size_of_image: u32,
    pub virtual_size: u32,
    /// Bytes of section data in the file; `None`: as long as what was put in.
    pub raw_size: Option<u32>,
    data: Vec<u8>,
    imports: u32,
    exports: (u32, u32),
    pub relocations: (u32, u32),
    pub characteristics: u16,
    pub tls: u32,
}

impl Pe {
    pub fn new() -> Pe {
        Pe {
            machine: 0x8664,
            size_of_image: 0x10000,
            virtual_size: 0x2000,
            raw_size: None,
            data: vec![0xC3; 16],
            imports: 0,
            exports: (0, 0),
            relocations: (0, 0),
            characteristics: 0x22,
            tls: 0,
        }
    }

    /// Appends bytes to the section and returns their RVA.
    pub fn put(&mut self, bytes: &[u8]) -> u32 {
        while self.data.len() % 8 != 0 {
            self.data.push(0);
        }
        let at = RVA + self.data.len() as u32;
        self.data.extend_from_slice(bytes);
        at
    }

    /// The import directory: for every DLL the functions; a name `#n` is an import by ordinal.
    pub fn imports(&mut self, list: &[(&str, &[&str])]) {
        let mut descriptors = Vec::new();
        for (dll, functions) in list {
            let mut thunks = Vec::new();
            for function in *functions {
                let value = match function.strip_prefix('#') {
                    Some(n) => 1u64 << 63 | n.parse::<u64>().unwrap(),
                    None => {
                        let mut entry = vec![0, 0];
                        entry.extend_from_slice(function.as_bytes());
                        entry.push(0);
                        u64::from(self.put(&entry))
                    }
                };
                thunks.extend_from_slice(&value.to_le_bytes());
            }
            thunks.extend_from_slice(&[0; 8]);
            let name = self.put(format!("{dll}\0").as_bytes());
            let table = self.put(&thunks);
            descriptors.extend_from_slice(&[table, 0, 0, name, table]);
        }
        descriptors.extend_from_slice(&[0; 5]);
        let bytes: Vec<u8> = descriptors.iter().flat_map(|v: &u32| v.to_le_bytes()).collect();
        self.imports = self.put(&bytes);
    }

    /// The export directory with these names.
    pub fn exports(&mut self, names: &[&str]) {
        let pointers: Vec<u8> =
            names.iter().flat_map(|n| self.put(format!("{n}\0").as_bytes()).to_le_bytes()).collect();
        let pointers = self.put(&pointers);
        let ordinals: Vec<u8> = (0..names.len() as u16).flat_map(u16::to_le_bytes).collect();
        let ordinals = self.put(&ordinals);
        // the functions lie at RVA 0x1000, outside the export directory, so they are no forwarders
        let functions: Vec<u8> = names.iter().flat_map(|_| RVA.to_le_bytes()).collect();
        let functions = self.put(&functions);
        let n = names.len() as u32;
        let directory = [0, 0, 0, 0, 1, n, n, functions, pointers, ordinals];
        let bytes: Vec<u8> = directory.iter().flat_map(|v: &u32| v.to_le_bytes()).collect();
        self.exports = (self.put(&bytes), 40);
    }

    pub fn build(&self) -> Vec<u8> {
        let raw_size = self.raw_size.unwrap_or(self.data.len() as u32);
        let mut file = vec![0u8; RAW as usize];
        let mut set = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
        set(0, b"MZ");
        set(0x3C, &0x80u32.to_le_bytes());
        set(0x80, b"PE\0\0");
        set(0x84, &self.machine.to_le_bytes());
        set(0x86, &1u16.to_le_bytes());
        set(0x94, &240u16.to_le_bytes());
        set(0x96, &self.characteristics.to_le_bytes());
        let optional = 0x98;
        set(optional, &0x20Bu16.to_le_bytes());
        set(optional + 16, &RVA.to_le_bytes());
        set(optional + 24, &0x1_4000_0000u64.to_le_bytes());
        set(optional + 56, &self.size_of_image.to_le_bytes());
        set(optional + 60, &RAW.to_le_bytes());
        set(optional + 108, &16u32.to_le_bytes());
        set(optional + 112, &self.exports.0.to_le_bytes());
        set(optional + 116, &self.exports.1.to_le_bytes());
        set(optional + 120, &self.imports.to_le_bytes());
        set(optional + 152, &self.relocations.0.to_le_bytes());
        set(optional + 156, &self.relocations.1.to_le_bytes());
        set(optional + 184, &self.tls.to_le_bytes());
        let section = optional + 240;
        set(section, b".text");
        set(section + 8, &self.virtual_size.to_le_bytes());
        set(section + 12, &RVA.to_le_bytes());
        set(section + 16, &raw_size.to_le_bytes());
        set(section + 20, &RAW.to_le_bytes());
        set(section + 36, &0x6000_0020u32.to_le_bytes());
        file.extend_from_slice(&self.data);
        file
    }
}
