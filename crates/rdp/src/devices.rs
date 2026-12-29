//! The RDPDR static channel: what of this computer the server may use as its own devices,
//! smart cards ([`crate::cards`]), shared folders ([`crate::drives`]) and printers
//! ([`crate::printers`]). Only what the user turned on for the host is announced.

use std::sync::Arc;

use ironrdp_rdpdr::Rdpdr;
use ironrdp_rdpdr::backend::{RdpdrBackend, RdpdrPrinter};
use ironrdp_rdpdr::pdu::efs::{
    DeviceControlRequest, DeviceIoRequest, PrinterIoRequest, ServerDeviceAnnounceResponse,
    ServerDriveIoRequest,
};
use ironrdp_rdpdr::pdu::esc::{ScardCall, ScardIoCtlCode};
use ironrdp_svc::SvcMessage;

use crate::cards::Cards;
use crate::drives::Drives;
use crate::printers::Printers;

/// The smart card device; folders follow from [`crate::drives::FIRST_DEVICE`], then printers.
const CARDS_DEVICE: u32 = 1;

#[derive(Debug)]
pub struct Devices {
    cards: Option<Cards>,
    drives: Option<Drives>,
    printers: Option<Arc<Printers>>,
}

ironrdp_core::impl_as_any!(Devices);

impl Devices {
    /// The hosts file was locked: cards are reset, open files closed.
    pub fn lock(&mut self) {
        if let Some(cards) = &mut self.cards {
            cards.lock();
        }
        if let Some(drives) = &self.drives {
            drives.lock();
        }
        if let Some(printers) = &self.printers {
            printers.drop_jobs();
        }
    }
}

impl RdpdrBackend for Devices {
    fn reset(&mut self) -> ironrdp_pdu::PduResult<()> {
        if let Some(drives) = &mut self.drives {
            drives.reset();
        }
        if let Some(printers) = &self.printers {
            printers.reset();
        }
        self.cards.as_mut().map_or(Ok(()), RdpdrBackend::reset)
    }

    fn restore_drive(&mut self, _: u32) -> ironrdp_pdu::PduResult<()> {
        Ok(())
    }

    /// The server refused a folder.
    fn remove_drive(&mut self, device_id: u32) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        if let Some(drives) = &mut self.drives {
            drives.remove(device_id);
        }
        Ok(Vec::new())
    }

    fn handle_server_device_announce_response(
        &mut self,
        _: ServerDeviceAnnounceResponse,
    ) -> ironrdp_pdu::PduResult<()> {
        Ok(())
    }

    fn handle_scard_call(
        &mut self,
        req: DeviceControlRequest<ScardIoCtlCode>,
        call: ScardCall,
    ) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        match &mut self.cards {
            Some(cards) => cards.handle_scard_call(req, call),
            None => Ok(Vec::new()),
        }
    }

    fn handle_drive_io_request(
        &mut self,
        req: ServerDriveIoRequest,
    ) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        if let Some(drives) = &self.drives {
            drives.submit(req);
        }
        Ok(Vec::new())
    }

    fn handle_printer_io_request(
        &mut self,
        req: PrinterIoRequest,
    ) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        Ok(self
            .printers
            .as_ref()
            .map(|p| p.handle(req))
            .into_iter()
            .collect())
    }

    fn reject_printer_write(
        &mut self,
        req: DeviceIoRequest,
    ) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        Ok(self
            .printers
            .as_ref()
            .map(|p| p.reject(req))
            .into_iter()
            .collect())
    }

    fn poll_deferred_messages(&mut self) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        let mut out = match &mut self.cards {
            Some(cards) => cards.poll_deferred_messages()?,
            None => Vec::new(),
        };
        if let Some(drives) = &self.drives {
            out.extend(drives.take());
        }
        if let Some(printers) = &self.printers {
            out.extend(printers.take());
        }
        Ok(out)
    }
}

/// Answers requests about folders and printers that never reach the channel.
pub struct Refuser {
    drives: Option<Arc<crate::drives::Refuser>>,
    printers: Option<Arc<Printers>>,
}

impl Refuser {
    /// `message`: an RDPDR PDU, or its beginning.
    pub fn refuse(&self, message: &[u8]) {
        if let Some(drives) = &self.drives {
            drives.refuse(message);
        }
        if let Some(printers) = &self.printers {
            printers.refuse(message);
        }
    }

    /// A request was lost unread: no print job can be known to be whole.
    pub fn lost(&self) {
        if let Some(printers) = &self.printers {
            printers.drop_jobs();
        }
    }
}

/// RDPDR, with these devices or with none; a PDU it cannot process is dropped (answered, when
/// it is a request about a folder or a printer) instead of failing the whole session.
#[derive(Debug)]
pub struct SafeRdpdr(Rdpdr);

impl SafeRdpdr {
    pub fn new(
        cards: Option<Cards>,
        drives: Option<Drives>,
        printers: Option<Arc<Printers>>,
    ) -> Self {
        let has_cards = cards.is_some();
        let shared = drives.as_ref().map(Drives::announced);
        let announced = printers.clone();
        let backend = Box::new(Devices {
            cards,
            drives,
            printers,
        });
        let mut channel = Rdpdr::new(backend, "mugs".into());
        if has_cards {
            channel = channel.with_smartcard(CARDS_DEVICE);
        }
        if let Some(shared) = shared {
            channel = channel.with_drives(Some(shared));
        }
        for (i, (id, name)) in announced.iter().flat_map(|p| p.announced()).enumerate() {
            let driver = crate::printers::DRIVER.to_owned();
            let printer = RdpdrPrinter::new(id, name.clone(), driver).with_default(i == 0);
            channel = channel.with_redirected_printer(printer);
        }
        Self(channel)
    }

    fn devices(&mut self) -> Option<&mut Devices> {
        self.0.downcast_backend_mut::<Devices>()
    }

    /// The smart card side, when this channel has one.
    #[cfg(test)]
    pub fn cards(&mut self) -> Option<&mut Cards> {
        self.devices()?.cards.as_mut()
    }

    pub fn lock(&mut self) {
        if let Some(devices) = self.devices() {
            devices.lock();
        }
    }

    /// For requests that never reach the channel (too large, with cards too); `None` without
    /// devices.
    pub fn refuser(&mut self) -> Option<Arc<Refuser>> {
        let devices = self.devices()?;
        let drives = devices.drives.as_ref().map(Drives::refuser);
        let printers = devices.printers.clone();
        let any = devices.cards.is_some() || drives.is_some() || printers.is_some();
        any.then(|| Arc::new(Refuser { drives, printers }))
    }

    /// Offers the server no device of this computer.
    pub fn empty() -> Self {
        let none = Box::new(ironrdp_rdpdr::backend::noop::NoopRdpdrBackend);
        Self(Rdpdr::new(none, "mugs".into()))
    }
}

ironrdp_core::impl_as_any!(SafeRdpdr);

impl ironrdp_svc::SvcProcessor for SafeRdpdr {
    fn channel_name(&self) -> ironrdp_pdu::gcc::ChannelName {
        self.0.channel_name()
    }
    fn compression_condition(&self) -> ironrdp_svc::CompressionCondition {
        self.0.compression_condition()
    }
    fn start(&mut self) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        self.0.start()
    }
    fn process(&mut self, payload: &[u8]) -> ironrdp_pdu::PduResult<Vec<SvcMessage>> {
        match self.0.process(payload) {
            Ok(out) => Ok(out),
            Err(e) => {
                eprintln!("rdpdr: skipped a PDU: {}", crate::error_chain(&e));
                if let Some(refuser) = self.refuser() {
                    refuser.refuse(payload);
                }
                Ok(Vec::new())
            }
        }
    }
}

impl ironrdp_svc::SvcClientProcessor for SafeRdpdr {}

/// The frame with the answers that are ready, if any.
pub fn replies(
    stage: &mut ironrdp_session::ActiveStage,
) -> ironrdp_session::SessionResult<Vec<ironrdp_session::ActiveStageOutput>> {
    let Some(Ok(messages)) = stage
        .get_svc_processor_mut::<SafeRdpdr>()
        .map(|r| r.0.poll_deferred_messages())
    else {
        return Ok(Vec::new());
    };
    if messages.is_empty() {
        return Ok(Vec::new());
    }
    let frame = stage.process_svc_processor_messages(ironrdp_svc::SvcProcessorMessages::<
        SafeRdpdr,
    >::new(messages))?;
    Ok(vec![ironrdp_session::ActiveStageOutput::ResponseFrame(
        frame,
    )])
}
