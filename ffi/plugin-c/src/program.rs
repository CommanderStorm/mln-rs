//! Memory-isolated Plugin ABI [`ProgramHandle`] implementation.

use core::any::Any;
use std::sync::Arc;

use mln_plugin::backend::ProgramHandle;
use mln_plugin::{Program, ProgramDesc, Result};
use mln_plugin_abi::HostOp;
use mln_plugin_abi::wire::{NameReq, U32Reply};

use crate::convert::{abi_err, program_desc_to_json};
use crate::transport::HostClient;

#[derive(Debug)]
pub(crate) struct AbiProgram {
    host: HostClient,
    handle: u64,
}

impl AbiProgram {
    #[must_use]
    pub(crate) const fn handle(&self) -> u64 {
        self.handle
    }
}

impl Drop for AbiProgram {
    fn drop(&mut self) {
        self.host.release_handle(HostOp::ProgramRelease, self.handle);
    }
}

impl ProgramHandle for AbiProgram {
    fn buffer_id(&self, name: &str) -> Result<u32> {
        let req = NameReq { name: name.to_owned() };
        let (reply, _): (U32Reply, _) = self.host.call_wire(HostOp::ProgramBufferId, self.handle, &req, &[])?;
        Ok(reply.value)
    }

    fn texture_slot(&self, name: &str) -> Result<u32> {
        let req = NameReq { name: name.to_owned() };
        let (reply, _): (U32Reply, _) = self.host.call_wire(HostOp::ProgramTextureSlot, self.handle, &req, &[])?;
        Ok(reply.value)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub(crate) fn create_program(host: HostClient, desc: &ProgramDesc<'_>) -> Result<Program> {
    let desc_json = mln_plugin_abi::encode_json(&program_desc_to_json(desc)).map_err(abi_err)?;
    let handle = host.call_u64(HostOp::ProgramCreate, 0, &desc_json, &[])?;
    Ok(Program::from_handle(Arc::new(AbiProgram { host, handle })))
}
