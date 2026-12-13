//! Pixel transfers in the background with SPI DMA on an ESP32-C3
//!
//! This example implements `NonBlockingInterface` with the SPI DMA driver of
//! `esp-hal`. It renders an animation into two strip buffers. While the DMA
//! sends one strip to the display, the CPU renders the next strip into the other
//! buffer.
//!
//! The following wiring is assumed:
//! - SCK => GPIO6
//! - MOSI => GPIO7
//! - CS => GPIO10
//! - DC => GPIO4
//! - RST => GPIO5

#![no_std]
#![no_main]

use esp_backtrace as _;
use esp_hal::{
    delay::Delay,
    dma::DmaTxBuf,
    dma_tx_buffer,
    gpio::{Level, Output, OutputConfig},
    main,
    spi::{
        master::{Config, Spi, SpiDma, SpiDmaTransfer},
        Mode,
    },
    time::Rate,
    Blocking,
};
use mipidsi::{
    interface::{Interface, InterfaceKind, NonBlockingInterface, StartPixelsError},
    models::ST7789,
    nb, Builder,
};

esp_bootloader_esp_idf::esp_app_desc!();

const WIDTH: u16 = 240;
const HEIGHT: u16 = 320;
/// Number of display rows in one strip buffer.
const STRIP_ROWS: u16 = 20;
/// Size of one strip buffer: RGB565 uses 2 bytes for each pixel.
const STRIP_SIZE: usize = WIDTH as usize * STRIP_ROWS as usize * 2;

/// Display interface that sends pixel data with SPI DMA in the background.
///
/// Commands and pixel data from `send_pixels` use blocking writes. Pixel data
/// from `start_pixels` uses a DMA transfer, which continues after the function
/// returns. `wait_pixels` polls the state of the DMA transfer.
struct DmaSpiInterface<'d> {
    /// The SPI driver, if no transfer is running.
    spi: Option<SpiDma<'d, Blocking>>,
    /// The running transfer, which owns the SPI driver and the buffer.
    transfer: Option<SpiDmaTransfer<'d, Blocking, DmaTxBuf>>,
    /// The buffer of the last transfer that ended.
    buffer: Option<DmaTxBuf>,
    dc: Output<'d>,
}

impl<'d> DmaSpiInterface<'d> {
    fn new(spi: SpiDma<'d, Blocking>, dc: Output<'d>) -> Self {
        Self {
            spi: Some(spi),
            transfer: None,
            buffer: None,
            dc,
        }
    }

    /// Waits for the end of the running transfer and returns the SPI driver.
    fn bus(&mut self) -> &mut SpiDma<'d, Blocking> {
        if let Some(transfer) = self.transfer.take() {
            let (spi, buffer) = transfer.wait();
            self.spi = Some(spi);
            self.buffer = Some(buffer);
        }

        // Exactly one of `spi` and `transfer` contains the SPI driver.
        self.spi.as_mut().unwrap()
    }
}

impl Interface for DmaSpiInterface<'_> {
    type Word = u8;
    type Error = esp_hal::spi::Error;

    const KIND: InterfaceKind = InterfaceKind::Serial4Line;

    fn send_command(&mut self, command: u8, args: &[u8]) -> Result<(), Self::Error> {
        self.bus();
        let spi = self.spi.as_mut().unwrap();

        self.dc.set_low();
        spi.write(&[command])?;
        self.dc.set_high();
        if !args.is_empty() {
            spi.write(args)?;
        }

        Ok(())
    }

    fn send_pixels<const N: usize>(
        &mut self,
        pixels: impl IntoIterator<Item = [Self::Word; N]>,
    ) -> Result<(), Self::Error> {
        let spi = self.bus();

        // Small writes use the SPI FIFO, without DMA.
        let mut chunk = [0; 63];
        let chunk_size = chunk.len() / N * N;
        let mut length = 0;
        for pixel in pixels {
            chunk[length..length + N].copy_from_slice(&pixel);
            length += N;
            if length == chunk_size {
                spi.write(&chunk[..length])?;
                length = 0;
            }
        }
        if length > 0 {
            spi.write(&chunk[..length])?;
        }

        Ok(())
    }

    fn send_repeated_pixel<const N: usize>(
        &mut self,
        pixel: [Self::Word; N],
        count: u32,
    ) -> Result<(), Self::Error> {
        self.send_pixels((0..count).map(|_| pixel))
    }
}

impl NonBlockingInterface for DmaSpiInterface<'_> {
    type Buffer = DmaTxBuf;

    /// Starts a DMA transfer of all the bytes in `buffer`.
    ///
    /// A transfer can send at most 32736 bytes.
    fn start_pixels(
        &mut self,
        buffer: Self::Buffer,
    ) -> Result<(), StartPixelsError<Self::Error, Self::Buffer>> {
        self.bus();
        let spi = self.spi.take().unwrap();

        match spi.write_buffer(buffer.len(), buffer) {
            Ok(transfer) => {
                self.transfer = Some(transfer);
                Ok(())
            }
            Err((error, spi, buffer)) => {
                self.spi = Some(spi);
                Err(StartPixelsError { error, buffer })
            }
        }
    }

    fn wait_pixels(&mut self) -> nb::Result<Option<Self::Buffer>, Self::Error> {
        if self
            .transfer
            .as_ref()
            .is_some_and(|transfer| !transfer.is_done())
        {
            return Err(nb::Error::WouldBlock);
        }

        self.bus();
        Ok(self.buffer.take())
    }
}

#[main]
fn main() -> ! {
    let peripherals = esp_hal::init(esp_hal::Config::default());
    let mut delay = Delay::new();

    let dc = Output::new(peripherals.GPIO4, Level::Low, OutputConfig::default());
    let rst = Output::new(peripherals.GPIO5, Level::High, OutputConfig::default());

    let spi = Spi::new(
        peripherals.SPI2,
        Config::default()
            .with_frequency(Rate::from_mhz(40))
            .with_mode(Mode::_0),
    )
    .unwrap()
    .with_sck(peripherals.GPIO6)
    .with_mosi(peripherals.GPIO7)
    .with_cs(peripherals.GPIO10)
    .with_dma(peripherals.DMA_CH0);

    let di = DmaSpiInterface::new(spi, dc);
    let mut display = Builder::new(ST7789, di)
        .display_size(WIDTH, HEIGHT)
        .reset_pin(rst)
        .init(&mut delay)
        .unwrap();

    // Two strip buffers: the CPU renders into one while the DMA sends the other.
    let mut next = Some(dma_tx_buffer!(STRIP_SIZE).unwrap());
    let mut spare = Some(dma_tx_buffer!(STRIP_SIZE).unwrap());

    let mut frame: u16 = 0;
    loop {
        for y in (0..HEIGHT).step_by(STRIP_ROWS as usize) {
            let mut buffer = next.take().unwrap();
            render_strip(buffer.as_mut_slice(), y, frame);

            // Waits for the end of the previous transfer and gets its buffer back.
            next = nb::block!(display.set_pixels_raw_wait()).unwrap();
            next = next.or_else(|| spare.take());

            // Sends the address window and starts the transfer of `buffer`. The
            // next strip is rendered into `next` while `buffer` is on the bus.
            display
                .set_pixels_raw_start(0, y, WIDTH - 1, y + STRIP_ROWS - 1, buffer)
                .unwrap();
        }

        frame = frame.wrapping_add(1);
    }
}

/// Renders the rows `y` to `y + STRIP_ROWS - 1` of a moving color gradient.
///
/// The pixel data is RGB565 in big endian byte order, as the display expects
/// it on the SPI bus.
fn render_strip(buffer: &mut [u8], y: u16, frame: u16) {
    for (index, pixel) in buffer.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let x = index as u16 % WIDTH;
        let row = y + index as u16 / WIDTH;

        let red = (x.wrapping_add(frame) >> 3) & 0x1F;
        let green = (row.wrapping_add(frame) >> 2) & 0x3F;
        let blue = ((x ^ row) >> 4) & 0x1F;
        let color = (red << 11) | (green << 5) | blue;

        *pixel = color.to_be_bytes();
    }
}
