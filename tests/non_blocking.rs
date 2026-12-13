use embedded_graphics::{pixelcolor::Rgb565, prelude::*};
use embedded_hal::delay::DelayNs;
use mipidsi::{
    interface::{Interface, InterfaceKind, NonBlockingInterface, StartPixelsError},
    models::ST7789,
    nb, Builder,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Command(u8, Vec<u8>),
    Pixels,
    Start(Vec<u8>),
    End,
}

/// Interface that simulates a background transfer.
///
/// A started transfer stays "running" until the next use of the bus or until
/// `wait_pixels` was called `busy_polls` times, which logs `Event::End`.
#[derive(Default)]
struct MockInterface {
    log: Vec<Event>,
    running: bool,
    buffer: Option<Vec<u8>>,
    fail_commands: bool,
    fail_start: bool,
    /// Buffers that were not returned by `wait_pixels`.
    dropped: Vec<Vec<u8>>,
    /// Number of calls to `wait_pixels` that return `WouldBlock` after a start.
    busy_polls: usize,
    remaining_polls: usize,
}

impl MockInterface {
    fn end_transfer(&mut self) {
        if self.running {
            self.running = false;
            self.log.push(Event::End);
        }
    }
}

impl Interface for MockInterface {
    type Word = u8;
    type Error = ();

    const KIND: InterfaceKind = InterfaceKind::Serial4Line;

    fn send_command(&mut self, command: u8, args: &[u8]) -> Result<(), Self::Error> {
        self.end_transfer();
        if self.fail_commands {
            return Err(());
        }
        self.log.push(Event::Command(command, args.to_vec()));
        Ok(())
    }

    fn send_pixels<const N: usize>(
        &mut self,
        pixels: impl IntoIterator<Item = [Self::Word; N]>,
    ) -> Result<(), Self::Error> {
        self.end_transfer();
        pixels.into_iter().for_each(drop);
        self.log.push(Event::Pixels);
        Ok(())
    }

    fn send_repeated_pixel<const N: usize>(
        &mut self,
        _pixel: [Self::Word; N],
        _count: u32,
    ) -> Result<(), Self::Error> {
        self.end_transfer();
        self.log.push(Event::Pixels);
        Ok(())
    }
}

impl NonBlockingInterface for MockInterface {
    type Buffer = Vec<u8>;

    fn start_pixels(
        &mut self,
        buffer: Self::Buffer,
    ) -> Result<(), StartPixelsError<Self::Error, Self::Buffer>> {
        self.end_transfer();
        if self.fail_start {
            return Err(StartPixelsError { error: (), buffer });
        }
        self.log.push(Event::Start(buffer.clone()));
        self.running = true;
        self.remaining_polls = self.busy_polls;
        if let Some(previous) = self.buffer.replace(buffer) {
            self.dropped.push(previous);
        }
        Ok(())
    }

    fn wait_pixels(&mut self) -> nb::Result<Option<Self::Buffer>, Self::Error> {
        if self.running && self.remaining_polls > 0 {
            self.remaining_polls -= 1;
            return Err(nb::Error::WouldBlock);
        }
        self.end_transfer();
        Ok(self.buffer.take())
    }
}

struct NoDelay;

impl DelayNs for NoDelay {
    fn delay_ns(&mut self, _ns: u32) {}
}

fn address_window(sx: u16, sy: u16, ex: u16, ey: u16) -> [Event; 3] {
    let bytes = |a: u16, b: u16| [a.to_be_bytes(), b.to_be_bytes()].concat();
    [
        Event::Command(0x2A, bytes(sx, ex)),
        Event::Command(0x2B, bytes(sy, ey)),
        Event::Command(0x2C, vec![]),
    ]
}

/// Returns the events logged after the start of the transfer of `buffer`.
fn events_after_start(log: &[Event], buffer: &[u8]) -> Vec<Event> {
    let start = log.iter().position(|e| *e == Event::Start(buffer.to_vec()));
    log[start.unwrap() + 1..].to_vec()
}

#[test]
fn start_sends_address_window_then_starts_transfer() {
    let mut di = MockInterface::default();
    {
        let mut display = Builder::new(ST7789, &mut di).init(&mut NoDelay).unwrap();
        di_log_clear(&mut display);

        display
            .set_pixels_raw_start(10, 20, 12, 21, vec![1; 12])
            .unwrap();
    }

    let mut expected = address_window(10, 20, 12, 21).to_vec();
    expected.push(Event::Start(vec![1; 12]));
    assert_eq!(di.log, expected);
    assert!(di.running);
}

#[test]
fn wait_returns_buffer_once() {
    let mut display = Builder::new(ST7789, MockInterface::default())
        .init(&mut NoDelay)
        .unwrap();

    assert_eq!(display.set_pixels_raw_wait(), Ok(None));

    display
        .set_pixels_raw_start(0, 0, 0, 0, vec![1, 2])
        .unwrap();
    assert_eq!(display.set_pixels_raw_wait(), Ok(Some(vec![1, 2])));
    assert_eq!(display.set_pixels_raw_wait(), Ok(None));

    let (di, _, _) = display.release();
    assert_eq!(events_after_start(&di.log, &[1, 2]), [Event::End]);
}

#[test]
fn wait_does_not_block_while_transfer_runs() {
    let mut di = MockInterface {
        busy_polls: 2,
        ..Default::default()
    };
    {
        let mut display = Builder::new(ST7789, &mut di).init(&mut NoDelay).unwrap();

        display
            .set_pixels_raw_start(0, 0, 0, 0, vec![1, 2])
            .unwrap();
        assert_eq!(display.set_pixels_raw_wait(), Err(nb::Error::WouldBlock));
        assert_eq!(display.set_pixels_raw_wait(), Err(nb::Error::WouldBlock));
        assert_eq!(display.set_pixels_raw_wait(), Ok(Some(vec![1, 2])));
    }

    assert_eq!(events_after_start(&di.log, &[1, 2]), [Event::End]);
}

#[test]
fn double_buffering() {
    let mut di = MockInterface {
        busy_polls: 1,
        ..Default::default()
    };
    {
        let mut display = Builder::new(ST7789, &mut di).init(&mut NoDelay).unwrap();

        display
            .set_pixels_raw_start(0, 0, 0, 0, vec![1, 1])
            .unwrap();
        let first = nb::block!(display.set_pixels_raw_wait()).unwrap();
        display
            .set_pixels_raw_start(0, 1, 0, 1, vec![2, 2])
            .unwrap();
        let second = nb::block!(display.set_pixels_raw_wait()).unwrap();

        assert_eq!(first, Some(vec![1, 1]));
        assert_eq!(second, Some(vec![2, 2]));
    }

    // The first transfer ends before the address window of the second one is sent.
    let mut expected = vec![Event::End];
    expected.extend(address_window(0, 1, 0, 1));
    expected.extend([Event::Start(vec![2, 2]), Event::End]);
    assert_eq!(events_after_start(&di.log, &[1, 1]), expected);
}

#[test]
fn start_without_wait_drops_previous_buffer() {
    let mut di = MockInterface::default();
    {
        let mut display = Builder::new(ST7789, &mut di).init(&mut NoDelay).unwrap();

        display
            .set_pixels_raw_start(0, 0, 0, 0, vec![1, 1])
            .unwrap();
        display
            .set_pixels_raw_start(0, 1, 0, 1, vec![2, 2])
            .unwrap();

        assert_eq!(display.set_pixels_raw_wait(), Ok(Some(vec![2, 2])));
        assert_eq!(display.set_pixels_raw_wait(), Ok(None));
    }

    assert_eq!(di.dropped, [vec![1, 1]]);

    // The first transfer ends before the address window of the second one is sent.
    let mut expected = vec![Event::End];
    expected.extend(address_window(0, 1, 0, 1));
    expected.extend([Event::Start(vec![2, 2]), Event::End]);
    assert_eq!(events_after_start(&di.log, &[1, 1]), expected);
}

#[test]
fn other_display_functions_wait_for_running_transfer() {
    let mut di = MockInterface {
        busy_polls: 1,
        ..Default::default()
    };
    {
        let mut display = Builder::new(ST7789, &mut di).init(&mut NoDelay).unwrap();

        display
            .set_pixels_raw_start(0, 0, 0, 0, vec![3, 3])
            .unwrap();
        display.clear(Rgb565::BLACK).unwrap();

        // `clear` waited for the transfer, but the buffer stays in the interface.
        assert_eq!(display.set_pixels_raw_wait(), Ok(Some(vec![3, 3])));
    }

    let events = events_after_start(&di.log, &[3, 3]);
    assert_eq!(events.first(), Some(&Event::End));
    assert_eq!(events.last(), Some(&Event::Pixels));
}

#[test]
fn buffer_is_returned_if_commands_fail() {
    let mut display = Builder::new(ST7789, MockInterface::default())
        .init(&mut NoDelay)
        .unwrap();
    display
        .set_pixels_raw_start(0, 0, 0, 0, vec![1, 1])
        .unwrap();

    // SAFETY: only changes the behavior of the mock, no command is sent.
    unsafe { display.dcs() }.fail_commands = true;

    let error = display
        .set_pixels_raw_start(0, 1, 0, 1, vec![2, 2])
        .unwrap_err();
    assert_eq!(error.buffer, vec![2, 2]);

    // The buffer of the previous transfer stays in the interface.
    assert_eq!(display.set_pixels_raw_wait(), Ok(Some(vec![1, 1])));
}

#[test]
fn buffer_is_returned_if_transfer_does_not_start() {
    let mut display = Builder::new(ST7789, MockInterface::default())
        .init(&mut NoDelay)
        .unwrap();
    display
        .set_pixels_raw_start(0, 0, 0, 0, vec![1, 1])
        .unwrap();

    // SAFETY: only changes the behavior of the mock, no command is sent.
    unsafe { display.dcs() }.fail_start = true;

    let error = display
        .set_pixels_raw_start(0, 1, 0, 1, vec![2, 2])
        .unwrap_err();
    assert_eq!(error.buffer, vec![2, 2]);

    // The buffer of the previous transfer stays in the interface.
    assert_eq!(display.set_pixels_raw_wait(), Ok(Some(vec![1, 1])));
}

#[test]
fn display_offset_is_applied() {
    let mut di = MockInterface::default();
    {
        let mut display = Builder::new(ST7789, &mut di)
            .display_size(135, 240)
            .display_offset(52, 40)
            .init(&mut NoDelay)
            .unwrap();
        di_log_clear(&mut display);

        display
            .set_pixels_raw_start(0, 0, 0, 0, vec![0, 0])
            .unwrap();
    }

    let mut expected = address_window(52, 40, 52, 40).to_vec();
    expected.push(Event::Start(vec![0, 0]));
    assert_eq!(di.log, expected);
}

fn di_log_clear<RST: embedded_hal::digital::OutputPin>(
    display: &mut mipidsi::Display<&mut MockInterface, ST7789, RST>,
) {
    // SAFETY: only clears the log of the mock, no command is sent.
    unsafe { display.dcs() }.log.clear();
}
