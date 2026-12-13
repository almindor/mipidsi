use super::Interface;

/// Interface that can send pixel data in the background
///
/// [`start_pixels`](Self::start_pixels) starts a transfer, for example a DMA
/// transfer, and returns before the transfer ends. This lets the caller prepare
/// the next pixel data while the current pixel data is on the bus.
///
/// The interface takes ownership of the buffer while the transfer runs, so the
/// caller cannot change or free the data on the bus. After the transfer ends,
/// [`wait_pixels`](Self::wait_pixels) gives the buffer back.
///
/// [`wait_pixels`](Self::wait_pixels) does not block. It returns
/// [`nb::Error::WouldBlock`] while the transfer runs. Use [`nb::block!`] to wait
/// for the end of the transfer.
///
/// Call [`wait_pixels`](Self::wait_pixels) until it returns the buffer before
/// you start the next transfer, and before you drop or release the interface.
/// If the interface is dropped while a transfer runs, the result depends on the
/// implementation. For example, the transfer can stop before all the pixel data
/// is sent.
///
/// # Requirements for implementations
///
/// All methods of [`Interface`] and [`start_pixels`](Self::start_pixels) must
/// block until a running transfer ends before they use the bus. This makes
/// sure that a command is never sent during a pixel transfer.
///
/// After this internal wait, the interface keeps the buffer of the ended
/// transfer until [`wait_pixels`](Self::wait_pixels) returns it. The interface
/// also keeps the buffer if the internal wait fails.
pub trait NonBlockingInterface: Interface {
    /// Buffer that contains the pixel data of one transfer
    ///
    /// The type is an owned buffer, for example a DMA buffer of the HAL or a
    /// `&'static mut [u8]`. The pixel data must be encoded in the wire format
    /// expected by the display, as for
    /// [`Interface::send_raw_pixels`].
    type Buffer;

    /// Starts to send the pixel data in `buffer` and returns before the
    /// transfer ends
    ///
    /// `WriteMemoryStart` must be sent before calling this function.
    ///
    /// If a transfer is running, this function blocks until it ends before it
    /// starts the new transfer. If [`wait_pixels`](Self::wait_pixels) did not
    /// return the buffer of the previous transfer, the interface drops that
    /// buffer.
    ///
    /// If the new transfer does not start, this function returns `buffer` in the
    /// error. The interface keeps the buffer of the previous transfer, if it
    /// holds one.
    fn start_pixels(
        &mut self,
        buffer: Self::Buffer,
    ) -> Result<(), StartPixelsError<Self::Error, Self::Buffer>>;

    /// Returns the buffer of the last transfer after the transfer ends
    ///
    /// Returns [`nb::Error::WouldBlock`] while the transfer runs.
    ///
    /// Returns `Ok(None)` if the interface does not hold a buffer, for example if
    /// no transfer was started since the last call that returned a buffer.
    fn wait_pixels(&mut self) -> nb::Result<Option<Self::Buffer>, Self::Error>;
}

impl<T: NonBlockingInterface> NonBlockingInterface for &mut T {
    type Buffer = T::Buffer;

    fn start_pixels(
        &mut self,
        buffer: Self::Buffer,
    ) -> Result<(), StartPixelsError<Self::Error, Self::Buffer>> {
        T::start_pixels(self, buffer)
    }

    fn wait_pixels(&mut self) -> nb::Result<Option<Self::Buffer>, Self::Error> {
        T::wait_pixels(self)
    }
}

/// Error returned when a pixel transfer does not start
///
/// The error gives the buffer back to the caller, so that the buffer is not
/// lost.
pub struct StartPixelsError<E, B> {
    /// Error of the interface
    pub error: E,
    /// Buffer that was given to start the transfer
    pub buffer: B,
}

impl<E: core::fmt::Debug, B> core::fmt::Debug for StartPixelsError<E, B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StartPixelsError")
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "defmt")]
impl<E: defmt::Format, B> defmt::Format for StartPixelsError<E, B> {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(f, "StartPixelsError {{ error: {} }}", self.error)
    }
}
