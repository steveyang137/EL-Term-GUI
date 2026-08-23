//! Conway's Game of Life with an editable cursor and toroidal edges.

use std::time::Instant;

use super::{GameInput, GameState, Point, fill_rect};
use crate::domain::frame::Frame;

const CELL_SIZE: usize = 5;

pub struct LifeGame {
    width: usize,
    height: usize,
    columns: usize,
    rows: usize,
    cells: Vec<bool>,
    scratch: Vec<bool>,
    cursor: Point,
    state: GameState,
    generation: u64,
    speed: f64,
    last_step: Instant,
    random_state: u64,
}

impl LifeGame {
    pub fn new(width: usize, height: usize) -> Self {
        let columns = (width / CELL_SIZE).max(1);
        let rows = (height / CELL_SIZE).max(1);
        let mut game = Self {
            width,
            height,
            columns,
            rows,
            cells: vec![false; columns * rows],
            scratch: vec![false; columns * rows],
            cursor: Point {
                x: columns / 2,
                y: rows / 2,
            },
            state: GameState::Ready,
            generation: 0,
            speed: 12.0,
            last_step: Instant::now(),
            random_state: 0x434f_4e57_4159_4c49,
        };
        game.randomize();
        game
    }

    pub fn reset(&mut self) {
        self.randomize();
    }

    pub fn randomize(&mut self) {
        for index in 0..self.cells.len() {
            self.cells[index] = self.next_random() % 100 < 27;
        }
        self.generation = 0;
        self.state = GameState::Ready;
        self.last_step = Instant::now();
    }

    pub fn clear(&mut self) {
        self.cells.fill(false);
        self.generation = 0;
        self.state = GameState::Paused;
    }

    pub fn seed_glider(&mut self) {
        self.clear();
        let center_x = self.columns / 2;
        let center_y = self.rows / 2;
        for (dx, dy) in [(1_isize, 0_isize), (2, 1), (0, 2), (1, 2), (2, 2)] {
            let x = center_x.checked_add_signed(dx).unwrap_or(center_x) % self.columns;
            let y = center_y.checked_add_signed(dy).unwrap_or(center_y) % self.rows;
            self.cells[y * self.columns + x] = true;
        }
        self.cursor = Point {
            x: center_x,
            y: center_y,
        };
    }

    pub fn play(&mut self, now: Instant) {
        self.state = GameState::Running;
        self.last_step = now;
    }

    pub fn pause(&mut self) {
        if self.state == GameState::Running {
            self.state = GameState::Paused;
        }
    }

    pub fn handle_input(&mut self, input: GameInput) {
        match input {
            GameInput::Up => {
                self.cursor.y = if self.cursor.y == 0 {
                    self.rows - 1
                } else {
                    self.cursor.y - 1
                };
            }
            GameInput::Down => self.cursor.y = (self.cursor.y + 1) % self.rows,
            GameInput::Left => {
                self.cursor.x = if self.cursor.x == 0 {
                    self.columns - 1
                } else {
                    self.cursor.x - 1
                };
            }
            GameInput::Right => self.cursor.x = (self.cursor.x + 1) % self.columns,
        }
    }

    pub fn toggle_cursor(&mut self) {
        let index = self.cursor.y * self.columns + self.cursor.x;
        self.cells[index] = !self.cells[index];
        if self.state == GameState::Ready {
            self.state = GameState::Paused;
        }
    }

    pub fn tick(&mut self, now: Instant) -> Option<Frame> {
        if self.state != GameState::Running {
            return None;
        }
        let interval = 1.0 / self.speed.max(1.0);
        if now.saturating_duration_since(self.last_step).as_secs_f64() < interval {
            return None;
        }
        self.last_step = now;
        self.step_once();
        Some(self.render_frame())
    }

    pub fn step_once(&mut self) {
        for y in 0..self.rows {
            for x in 0..self.columns {
                let index = y * self.columns + x;
                let neighbors = self.neighbor_count(x, y);
                self.scratch[index] =
                    matches!((self.cells[index], neighbors), (true, 2 | 3) | (false, 3));
            }
        }
        std::mem::swap(&mut self.cells, &mut self.scratch);
        self.generation = self.generation.saturating_add(1);
    }

    pub fn render_frame(&self) -> Frame {
        let mut frame = Frame::blank(self.width, self.height);
        for y in 0..self.rows {
            for x in 0..self.columns {
                if self.cells[y * self.columns + x] {
                    fill_rect(
                        &mut frame,
                        x * CELL_SIZE,
                        y * CELL_SIZE,
                        CELL_SIZE - 1,
                        CELL_SIZE - 1,
                    );
                }
            }
        }

        if self.state != GameState::Running {
            let x = self.cursor.x * CELL_SIZE;
            let y = self.cursor.y * CELL_SIZE;
            for offset in 0..CELL_SIZE {
                frame.set_pixel(x + offset, y, true);
                frame.set_pixel(x + offset, y + CELL_SIZE - 1, true);
                frame.set_pixel(x, y + offset, true);
                frame.set_pixel(x + CELL_SIZE - 1, y + offset, true);
            }
        }
        frame
    }

    pub fn state(&self) -> GameState {
        self.state
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn population(&self) -> usize {
        self.cells.iter().filter(|cell| **cell).count()
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed.clamp(1.0, 60.0);
    }

    fn neighbor_count(&self, x: usize, y: usize) -> u8 {
        let mut count = 0;
        for dy in [-1_isize, 0, 1] {
            for dx in [-1_isize, 0, 1] {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let neighbor_x = (x as isize + dx).rem_euclid(self.columns as isize) as usize;
                let neighbor_y = (y as isize + dy).rem_euclid(self.rows as isize) as usize;
                count += u8::from(self.cells[neighbor_y * self.columns + neighbor_x]);
            }
        }
        count
    }

    fn next_random(&mut self) -> u64 {
        let mut value = self.random_state;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.random_state = value;
        value
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{GameState, LifeGame};

    #[test]
    fn life_frame_is_binary_and_complete() {
        let game = LifeGame::new(640, 400);
        let frame = game.render_frame();
        assert_eq!((frame.width, frame.height), (640, 400));
        assert!(frame.pixels.iter().all(|pixel| matches!(pixel, 0 | 1)));
        assert!(game.population() > 0);
    }

    #[test]
    fn blinker_oscillates_after_one_generation() {
        let mut game = LifeGame::new(25, 25);
        game.clear();
        let center = 2;
        for x in 1..=3 {
            game.cells[center * game.columns + x] = true;
        }
        game.step_once();
        assert!(game.cells[game.columns + center]);
        assert!(game.cells[2 * game.columns + center]);
        assert!(game.cells[3 * game.columns + center]);
        assert_eq!(game.population(), 3);
    }

    #[test]
    fn life_ticks_at_the_selected_generation_rate() {
        let now = Instant::now();
        let mut game = LifeGame::new(640, 400);
        game.play(now);
        assert!(game.tick(now + Duration::from_millis(20)).is_none());
        assert!(game.tick(now + Duration::from_millis(100)).is_some());
        assert_eq!(game.state(), GameState::Running);
        assert_eq!(game.generation(), 1);
    }
}
