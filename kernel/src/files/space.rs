//! What `statfs` and the mount list of a Linux program say of a volume.

use super::Files;
use crate::block::Result;
use crate::fs::Space;

/// The volume of a path: its file system, whether it can be written, and its size where the driver can tell.
pub struct VolumeSpace {
    pub kind: &'static str,
    pub writable: bool,
    pub space: Option<Space>,
}

impl Files {
    pub fn space(&mut self, path: &str) -> Result<VolumeSpace> {
        let spot = self.spot(path)?;
        let writable = self.mounted_list().iter().any(|v| v.0 == spot.id && v.1);
        let mut fs = self.fs_on(&spot)?;
        Ok(VolumeSpace { kind: fs.name(), writable, space: fs.space() })
    }
}
