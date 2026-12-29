//! Reading one file of the card through `fs_v1`, one request at a time.

use {
    core::{ptr, slice},
    fs_client::fs_v1::{Bindings, Client},
    libdevice_driver::DriverInit,
    libfs_channel::{FsChannel, Header, Op, ROOT, Status, request},
    libio_channel::{IoRec, NoEvent},
    libmeddle_runtime::{ChannelArea, PAGE_BYTES},
    libobject::{EventCountKey, RawKey},
};

/// The filesystem server's request queue: a request's header at the start of
/// the data area, its buffer in the pages after.
pub struct Files {
    client: Client,
    area: ChannelArea,
}

/// A file of the card.
pub struct File {
    pub node: u64,
    pub bytes: u64,
}

impl Files {
    /// The channel `init` was granted.
    ///
    /// # Panics
    ///
    /// Without one: the image has no `fat_fs` program.
    pub fn new(init: &DriverInit) -> Self {
        let client = Client::new(Bindings::from_imports(init.imports()));
        let area = client
            .channel()
            .expect("the image has no filesystem server to read boot.archive from");
        Self { client, area }
    }

    /// The channel's buffer.
    fn buffer(&self) -> (*mut u8, usize) {
        (
            (self.area.data.base + PAGE_BYTES) as *mut u8,
            usize::try_from(self.area.data.len - PAGE_BYTES).unwrap_or(0),
        )
    }

    /// Send one request with the first `len` bytes of the buffer, wait for it
    /// and give its header back.
    fn run(&self, op: Op, node: u64, position: u64, len: usize) -> Result<Header, Status> {
        let header_address = self.area.data.base;
        let buffer = IoRec {
            base: header_address + PAGE_BYTES,
            len: len as u64,
        };
        // SAFETY: the header lies at the start of the data area, mapped
        // read/write for good, and the server holds it only between a
        // submission and its completion, which is waited for below.
        unsafe {
            Header {
                op: op as u32,
                node,
                position,
                ..Header::default()
            }
            .write(header_address);
        }
        // SAFETY: Kickstart mapped the channel's control page read/write.
        let channel = unsafe { FsChannel::at(self.area.control) };
        let (mut submit, mut completions) = channel.requests.client(
            NoEvent,
            EventCountKey::from_key(RawKey::from_wire(self.area.event)),
        );
        submit
            .put(&request(0, header_address, buffer).expect("a request packet"))
            .expect("the FIFO has room for one request");
        self.client
            .submitted()
            .unwrap_or_else(|_error| panic!("the filesystem server refused a call"));
        completions
            .wait()
            .unwrap_or_else(|_error| panic!("the filesystem channel failed"));
        // SAFETY: the header of this request, back from the server.
        let header = unsafe { Header::read(header_address) };
        match Status::from_raw(header.status) {
            Some(Status::Done) => Ok(header),
            other => Err(other.unwrap_or(Status::Invalid)),
        }
    }

    /// Find the file `name` of the root directory.
    pub fn find(&self, name: &str) -> Result<File, Status> {
        let (buffer, capacity) = self.buffer();
        assert!(name.len() <= capacity, "a file name fits the buffer");
        // SAFETY: the buffer is this client's between requests, and no
        // shorter than the name.
        unsafe {
            ptr::copy_nonoverlapping(name.as_ptr(), buffer, name.len());
        }
        let found = self.run(Op::Find, ROOT, 0, name.len())?;
        if found.directory != 0 {
            return Err(Status::IsADirectory);
        }
        Ok(File {
            node: found.node,
            bytes: found.amount,
        })
    }

    /// Read `file` from its start into `into`, which is as long as it.
    ///
    /// # Panics
    ///
    /// When the file ends before `into` does.
    pub fn read(&self, file: &File, into: &mut [u8]) -> Result<(), Status> {
        let (buffer, capacity) = self.buffer();
        let mut position = 0;
        while position < into.len() {
            let wanted = capacity.min(into.len() - position);
            let header = self.run(Op::Read, file.node, position as u64, wanted)?;
            let read = usize::try_from(header.amount).unwrap_or(0).min(wanted);
            assert!(read != 0, "the file ends before its size");
            // SAFETY: the buffer is this client's between requests, and the
            // server filled the first `read` bytes of it.
            let bytes = unsafe { slice::from_raw_parts(buffer, read) };
            into[position..position + read].copy_from_slice(bytes);
            position += read;
        }
        Ok(())
    }
}
