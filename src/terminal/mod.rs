//! PTY-backed terminal state and monochrome renderer.

use std::{
    cell::RefCell,
    collections::HashMap,
    io::{Read, Write},
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

use font8x8::{BASIC_FONTS, BLOCK_FONTS, BOX_FONTS, LATIN_FONTS, UnicodeFonts};
use fontdue::{Font, FontSettings};
use portable_pty::{CommandBuilder, MasterPty, PtySize};
use unicode_width::UnicodeWidthChar;

use crate::{
    domain::frame::Frame,
    fonts::{FontRole, load_font},
};

const GLYPH_THRESHOLD: u8 = 72;
const CELL_WIDTH: usize = 8;
const CELL_HEIGHT: usize = 16;

enum WriterCommand {
    Bytes(Vec<u8>),
    Shutdown,
}

enum ReaderEvent {
    Output(Vec<u8>),
    Error(String),
    Eof,
}

struct TerminalProcess {
    _master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    writer_tx: Sender<WriterCommand>,
}

impl TerminalProcess {
    fn send(&self, bytes: Vec<u8>) -> Result<(), String> {
        self.writer_tx
            .send(WriterCommand::Bytes(bytes))
            .map_err(|error| error.to_string())
    }
}

impl Drop for TerminalProcess {
    fn drop(&mut self) {
        let _ = self.writer_tx.send(WriterCommand::Shutdown);
        let _ = self.child.kill();
    }
}

pub struct TerminalModel {
    parser: vt100::Parser,
    process: Option<TerminalProcess>,
    reader_rx: Option<Receiver<ReaderEvent>>,
    columns: u16,
    rows: u16,
    frame_width: usize,
    frame_height: usize,
    status: String,
    raster_fonts: TerminalRasterFonts,
}

impl TerminalModel {
    pub fn new(frame_width: usize, frame_height: usize) -> Self {
        let (columns, rows) = terminal_dimensions(frame_width, frame_height);
        Self {
            parser: vt100::Parser::new(rows, columns, 200),
            process: None,
            reader_rx: None,
            columns,
            rows,
            frame_width,
            frame_height,
            status: "Stopped".to_owned(),
            raster_fonts: TerminalRasterFonts::load(),
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.stop();
        self.parser = vt100::Parser::new(self.rows, self.columns, 200);

        let pty_system = portable_pty::native_pty_system();
        let pty_size = self.pty_size();
        let pair = pty_system
            .openpty(pty_size)
            .map_err(|error| format!("could not open PTY: {error}"))?;
        // Some PTY backends apply the initial size only to the slave. Resizing the master before
        // spawn makes the TIOCGWINSZ result unambiguous for the shell and its children.
        pair.master
            .resize(pty_size)
            .map_err(|error| format!("could not size PTY: {error}"))?;

        let shell = default_shell();
        let mut command = CommandBuilder::new(&shell);
        command.env("TERM", "xterm-256color");
        command.env("COLUMNS", self.columns.to_string());
        command.env("LINES", self.rows.to_string());
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| format!("could not start {shell}: {error}"))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| format!("could not clone PTY reader: {error}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|error| format!("could not take PTY writer: {error}"))?;

        let (reader_tx, reader_rx) = mpsc::channel();
        thread::Builder::new()
            .name("elterm-pty-reader".to_owned())
            .spawn(move || read_pty(&mut reader, reader_tx))
            .map_err(|error| format!("could not start PTY reader: {error}"))?;

        let (writer_tx, writer_rx) = mpsc::channel();
        thread::Builder::new()
            .name("elterm-pty-writer".to_owned())
            .spawn(move || write_pty(writer, writer_rx))
            .map_err(|error| format!("could not start PTY writer: {error}"))?;

        self.process = Some(TerminalProcess {
            _master: pair.master,
            child,
            writer_tx,
        });
        self.reader_rx = Some(reader_rx);
        self.status = format!("Running {shell} ({}×{})", self.columns, self.rows);
        Ok(())
    }

    pub fn stop(&mut self) {
        self.process = None;
        self.reader_rx = None;
        self.status = "Stopped".to_owned();
    }

    pub fn restart(&mut self) -> Result<(), String> {
        self.start()
    }

    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        self.process
            .as_ref()
            .ok_or_else(|| "terminal is not running".to_owned())?
            .send(bytes.to_vec())
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(receiver) = &self.reader_rx {
            for event in receiver.try_iter() {
                match event {
                    ReaderEvent::Output(bytes) => {
                        self.parser.process(&bytes);
                        changed = true;
                    }
                    ReaderEvent::Error(error) => {
                        self.status = format!("PTY error: {error}");
                    }
                    ReaderEvent::Eof => {
                        self.status = "Shell exited".to_owned();
                    }
                }
            }
        }
        if let Some(process) = &mut self.process
            && let Ok(Some(status)) = process.child.try_wait()
        {
            self.status = format!("Shell exited: {status}");
        }
        changed
    }

    pub fn is_running(&self) -> bool {
        self.process.is_some()
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    #[cfg(test)]
    fn dimensions(&self) -> (u16, u16) {
        (self.columns, self.rows)
    }

    pub fn screen_text(&self) -> String {
        self.parser.screen().contents()
    }

    pub fn render_frame(&self, width: usize, height: usize) -> Frame {
        let mut frame = Frame::blank(width, height);
        let screen = self.parser.screen();
        let (cursor_row, cursor_col) = screen.cursor_position();
        let (base_cell_width, cell_height) = (CELL_WIDTH, CELL_HEIGHT);

        for row in 0..self.rows {
            for column in 0..self.columns {
                let Some(cell) = screen.cell(row, column) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let character = cell.contents().chars().next().unwrap_or(' ');
                let glyph_width = if cell.is_wide() {
                    base_cell_width * 2
                } else {
                    base_cell_width
                };
                let glyph = render_glyph(&self.raster_fonts, character, glyph_width, cell_height);
                let cursor = !screen.hide_cursor() && (row, column) == (cursor_row, cursor_col);
                let inverse = cell.inverse() ^ cursor;

                for glyph_y in 0..cell_height {
                    for glyph_x in 0..glyph_width {
                        let glyph_on = glyph[glyph_y * glyph_width + glyph_x] != 0;
                        let underline = cell.underline() && glyph_y == cell_height - 1;
                        let on = (glyph_on || underline) ^ inverse;
                        frame.set_pixel(
                            column as usize * base_cell_width + glyph_x,
                            row as usize * cell_height + glyph_y,
                            on,
                        );
                    }
                }
            }
        }
        frame
    }

    fn pty_size(&self) -> PtySize {
        PtySize {
            rows: self.rows,
            cols: self.columns,
            pixel_width: u16::try_from(self.frame_width).unwrap_or(u16::MAX),
            pixel_height: u16::try_from(self.frame_height).unwrap_or(u16::MAX),
        }
    }
}

fn terminal_dimensions(frame_width: usize, frame_height: usize) -> (u16, u16) {
    (
        u16::try_from((frame_width / CELL_WIDTH).max(1)).unwrap_or(u16::MAX),
        u16::try_from((frame_height / CELL_HEIGHT).max(1)).unwrap_or(u16::MAX),
    )
}

type GlyphCacheKey = (char, usize, usize);
type CachedGlyph = Option<Vec<u8>>;

struct TerminalRasterFonts {
    fonts: Vec<Font>,
    cache: RefCell<HashMap<GlyphCacheKey, CachedGlyph>>,
}

impl TerminalRasterFonts {
    fn load() -> Self {
        let fonts = [FontRole::Icons, FontRole::Symbols, FontRole::Cjk]
            .into_iter()
            .filter_map(load_font)
            .filter_map(|loaded| {
                Font::from_bytes(
                    loaded.bytes,
                    FontSettings {
                        collection_index: loaded.collection_index,
                        scale: 16.0,
                        ..FontSettings::default()
                    },
                )
                .ok()
            })
            .collect();
        Self {
            fonts,
            cache: RefCell::new(HashMap::new()),
        }
    }

    fn rasterize(
        &self,
        character: char,
        target_width: usize,
        target_height: usize,
    ) -> Option<Vec<u8>> {
        let key = (character, target_width, target_height);
        if let Some(cached) = self.cache.borrow().get(&key) {
            return cached.clone();
        }

        let rasterized = self
            .fonts
            .iter()
            .find(|font| font.has_glyph(character))
            .and_then(|font| {
                let (metrics, bitmap) = font.rasterize(character, target_height as f32 - 1.0);
                fit_bitmap(
                    &bitmap,
                    metrics.width,
                    metrics.height,
                    target_width,
                    target_height,
                )
            });
        self.cache.borrow_mut().insert(key, rasterized.clone());
        rasterized
    }
}

fn render_glyph(
    fonts: &TerminalRasterFonts,
    character: char,
    width: usize,
    height: usize,
) -> Vec<u8> {
    if UnicodeWidthChar::width(character).unwrap_or(1) < 2
        && let Some(glyph) = bitmap_glyph(character)
    {
        return scale_bitmap_glyph(glyph, width, height);
    }
    fonts
        .rasterize(character, width, height)
        .unwrap_or_else(|| scale_bitmap_glyph(bitmap_glyph('?').unwrap_or([0; 8]), width, height))
}

fn scale_bitmap_glyph(glyph: [u8; 8], target_width: usize, target_height: usize) -> Vec<u8> {
    let mut output = vec![0; target_width * target_height];
    for target_y in 0..target_height {
        let source_y = target_y * 8 / target_height;
        for target_x in 0..target_width {
            let source_x = target_x * 8 / target_width;
            if glyph[source_y] & (1 << source_x) != 0 {
                output[target_y * target_width + target_x] = u8::MAX;
            }
        }
    }
    output
}

fn fit_bitmap(
    bitmap: &[u8],
    source_width: usize,
    source_height: usize,
    target_width: usize,
    target_height: usize,
) -> Option<Vec<u8>> {
    if source_width == 0 || source_height == 0 || bitmap.is_empty() {
        return None;
    }

    let scale = (target_width as f32 / source_width as f32)
        .min((target_height - 1) as f32 / source_height as f32)
        .min(1.0);
    let fitted_width = ((source_width as f32 * scale).round() as usize).max(1);
    let fitted_height = ((source_height as f32 * scale).round() as usize).max(1);
    let offset_x = (target_width - fitted_width) / 2;
    let offset_y = (target_height - fitted_height) / 2;
    let mut output = vec![0; target_width * target_height];

    for target_y in 0..fitted_height {
        let source_y = target_y * source_height / fitted_height;
        for target_x in 0..fitted_width {
            let source_x = target_x * source_width / fitted_width;
            if bitmap[source_y * source_width + source_x] >= GLYPH_THRESHOLD {
                output[(offset_y + target_y) * target_width + offset_x + target_x] = u8::MAX;
            }
        }
    }
    Some(output)
}

impl Drop for TerminalModel {
    fn drop(&mut self) {
        self.stop();
    }
}

fn bitmap_glyph(character: char) -> Option<[u8; 8]> {
    BASIC_FONTS
        .get(character)
        .or_else(|| LATIN_FONTS.get(character))
        .or_else(|| BOX_FONTS.get(character))
        .or_else(|| BLOCK_FONTS.get(character))
}

fn read_pty(reader: &mut Box<dyn Read + Send>, sender: Sender<ReaderEvent>) {
    let mut buffer = [0_u8; 4096];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => {
                let _ = sender.send(ReaderEvent::Eof);
                break;
            }
            Ok(length) => {
                if sender
                    .send(ReaderEvent::Output(buffer[..length].to_vec()))
                    .is_err()
                {
                    break;
                }
            }
            Err(error) => {
                let _ = sender.send(ReaderEvent::Error(error.to_string()));
                break;
            }
        }
    }
}

fn write_pty(mut writer: Box<dyn Write + Send>, receiver: Receiver<WriterCommand>) {
    for command in receiver {
        match command {
            WriterCommand::Bytes(bytes) => {
                if writer.write_all(&bytes).is_err() || writer.flush().is_err() {
                    break;
                }
            }
            WriterCommand::Shutdown => break,
        }
    }
}

fn default_shell() -> String {
    #[cfg(windows)]
    {
        std::env::var("COMSPEC").unwrap_or_else(|_| "powershell.exe".to_owned())
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::{CELL_HEIGHT, CELL_WIDTH, TerminalModel, TerminalRasterFonts, render_glyph};
    use std::{
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn original_layout_is_classic_eighty_by_twenty_five() {
        let terminal = TerminalModel::new(640, 400);
        assert_eq!(terminal.dimensions(), (80, 25));
        assert_eq!((CELL_WIDTH, CELL_HEIGHT), (8, 16));
    }

    #[test]
    fn live_pty_reports_the_same_size_as_the_renderer_when_requested() {
        if std::env::var_os("ELTERM_TEST_LIVE_TERMINAL").is_none() {
            return;
        }
        let mut terminal = TerminalModel::new(640, 400);
        terminal.start().unwrap();
        terminal
            .send(
                b"printf '\\033[2J\\033[HPTY_SIZE='; stty size; printf 'TPUT_COLS='; tput cols; printf 'TPUT_LINES='; tput lines\r",
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            terminal.poll();
            let screen = terminal.screen_text();
            if screen.contains("TPUT_LINES=25") {
                assert!(screen.contains("PTY_SIZE=25 80"), "{screen}");
                assert!(screen.contains("TPUT_COLS=80"), "{screen}");
                terminal.stop();
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "shell did not report terminal dimensions: {}",
            terminal.screen_text()
        );
    }

    #[test]
    fn ansi_output_becomes_a_binary_frame() {
        let mut terminal = TerminalModel::new(640, 400);
        terminal.parser.process(b"A\x1b[2;2HB");
        let frame = terminal.render_frame(640, 400);

        assert!(frame.pixels.iter().all(|pixel| matches!(pixel, 0 | 1)));
        assert!(frame.pixels.contains(&1));
    }

    #[test]
    fn portal_still_alive_control_sequences_render() {
        let mut terminal = TerminalModel::new(640, 400);
        terminal
            .parser
            .process(b"\x1b[?1049h\x1b[2J\x1b[3;5H\x1b[33;40;1mPORTAL\x1b[0m");

        assert!(terminal.screen_text().contains("PORTAL"));
        let frame = terminal.render_frame(640, 400);
        assert!(frame.pixels.iter().all(|pixel| matches!(pixel, 0 | 1)));
        assert!(frame.pixels.contains(&1));
    }

    #[test]
    fn cjk_character_uses_a_double_width_terminal_cell() {
        let mut terminal = TerminalModel::new(640, 400);
        terminal.parser.process("日".as_bytes());

        let first = terminal.parser.screen().cell(0, 0).unwrap();
        let second = terminal.parser.screen().cell(0, 1).unwrap();
        assert!(first.is_wide());
        assert!(second.is_wide_continuation());

        let rendered = terminal.render_frame(640, 400);
        assert!(rendered.pixels[..CELL_WIDTH * 2 * CELL_HEIGHT].contains(&1));
    }

    #[test]
    fn system_cjk_font_rasterizes_japanese_when_available() {
        let fonts = TerminalRasterFonts::load();
        if fonts.fonts.iter().any(|font| font.has_glyph('日')) {
            let japanese = render_glyph(&fonts, '日', 12, 12);
            let missing = render_glyph(&fonts, '\u{10ffff}', 12, 12);
            assert_ne!(japanese, missing);
            assert!(japanese.contains(&u8::MAX));
        }
    }

    #[test]
    fn system_icon_font_rasterizes_private_use_icons_when_available() {
        let fonts = TerminalRasterFonts::load();
        let icon = '\u{e0b0}';
        if fonts.fonts.iter().any(|font| font.has_glyph(icon)) {
            let rendered = render_glyph(&fonts, icon, 6, 12);
            let missing = render_glyph(&fonts, '\u{10ffff}', 6, 12);
            assert_ne!(rendered, missing);
            assert!(rendered.contains(&u8::MAX));
        }
    }
}
