//! Small self-contained games that render directly into the shared binary Frame.

mod life;
mod pacman;

pub use life::LifeGame;
pub use pacman::PacManGame;

use std::{collections::VecDeque, time::Instant};

use crate::domain::frame::Frame;

const CELL_SIZE: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameState {
    #[default]
    Ready,
    Running,
    Paused,
    GameOver,
    Won,
}

impl GameState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Running => "Running",
            Self::Paused => "Paused",
            Self::GameOver => "Game over",
            Self::Won => "You win",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameInput {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameKind {
    #[default]
    Snake,
    PacMan,
    Life,
}

impl GameKind {
    pub const ALL: [Self; 3] = [Self::Snake, Self::PacMan, Self::Life];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Snake => "Snake",
            Self::PacMan => "Pac-Man",
            Self::Life => "Game of Life",
        }
    }
}

pub struct GameHub {
    active: GameKind,
    snake: SnakeGame,
    pacman: PacManGame,
    life: LifeGame,
}

impl GameHub {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            active: GameKind::default(),
            snake: SnakeGame::new(width, height),
            pacman: PacManGame::new(width, height),
            life: LifeGame::new(width, height),
        }
    }

    pub fn active(&self) -> GameKind {
        self.active
    }

    pub fn set_active(&mut self, game: GameKind) {
        self.active = game;
    }

    pub fn reset(&mut self) {
        match self.active {
            GameKind::Snake => self.snake.reset(),
            GameKind::PacMan => self.pacman.reset(),
            GameKind::Life => self.life.reset(),
        }
    }

    pub fn play(&mut self, now: Instant) {
        match self.active {
            GameKind::Snake => self.snake.play(now),
            GameKind::PacMan => self.pacman.play(now),
            GameKind::Life => self.life.play(now),
        }
    }

    pub fn pause(&mut self) {
        match self.active {
            GameKind::Snake => self.snake.pause(),
            GameKind::PacMan => self.pacman.pause(),
            GameKind::Life => self.life.pause(),
        }
    }

    pub fn handle_input(&mut self, input: GameInput) {
        match self.active {
            GameKind::Snake => self.snake.handle_input(input),
            GameKind::PacMan => self.pacman.handle_input(input),
            GameKind::Life => self.life.handle_input(input),
        }
    }

    pub fn tick(&mut self, now: Instant) -> Option<Frame> {
        match self.active {
            GameKind::Snake => self.snake.tick(now),
            GameKind::PacMan => self.pacman.tick(now),
            GameKind::Life => self.life.tick(now),
        }
    }

    pub fn render_frame(&self) -> Frame {
        match self.active {
            GameKind::Snake => self.snake.render_frame(),
            GameKind::PacMan => self.pacman.render_frame(),
            GameKind::Life => self.life.render_frame(),
        }
    }

    pub fn state(&self) -> GameState {
        match self.active {
            GameKind::Snake => self.snake.state(),
            GameKind::PacMan => self.pacman.state(),
            GameKind::Life => self.life.state(),
        }
    }

    pub fn score(&self) -> u32 {
        match self.active {
            GameKind::Snake => self.snake.score(),
            GameKind::PacMan => self.pacman.score(),
            GameKind::Life => self.life.generation().try_into().unwrap_or(u32::MAX),
        }
    }

    pub fn speed(&self) -> f64 {
        match self.active {
            GameKind::Snake => self.snake.speed(),
            GameKind::PacMan => self.pacman.speed(),
            GameKind::Life => self.life.speed(),
        }
    }

    pub fn set_speed(&mut self, speed: f64) {
        match self.active {
            GameKind::Snake => self.snake.set_speed(speed),
            GameKind::PacMan => self.pacman.set_speed(speed),
            GameKind::Life => self.life.set_speed(speed),
        }
    }

    pub fn lives(&self) -> Option<u8> {
        (self.active == GameKind::PacMan).then(|| self.pacman.lives())
    }

    pub fn remaining_pellets(&self) -> Option<usize> {
        (self.active == GameKind::PacMan).then(|| self.pacman.remaining_pellets())
    }

    pub fn life_population(&self) -> Option<usize> {
        (self.active == GameKind::Life).then(|| self.life.population())
    }

    pub fn life_generation(&self) -> Option<u64> {
        (self.active == GameKind::Life).then(|| self.life.generation())
    }

    pub fn randomize_life(&mut self) {
        if self.active == GameKind::Life {
            self.life.randomize();
        }
    }

    pub fn clear_life(&mut self) {
        if self.active == GameKind::Life {
            self.life.clear();
        }
    }

    pub fn seed_life_glider(&mut self) {
        if self.active == GameKind::Life {
            self.life.seed_glider();
        }
    }

    pub fn toggle_life_cursor(&mut self) {
        if self.active == GameKind::Life {
            self.life.toggle_cursor();
        }
    }

    pub fn step_life(&mut self) {
        if self.active == GameKind::Life {
            self.life.step_once();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Point {
    x: usize,
    y: usize,
}

pub struct SnakeGame {
    width: usize,
    height: usize,
    columns: usize,
    rows: usize,
    snake: VecDeque<Point>,
    food: Point,
    direction: GameInput,
    queued_direction: GameInput,
    state: GameState,
    score: u32,
    speed: f64,
    last_step: Instant,
    random_state: u64,
}

impl SnakeGame {
    pub fn new(width: usize, height: usize) -> Self {
        let mut game = Self {
            width,
            height,
            columns: width / CELL_SIZE,
            rows: height / CELL_SIZE,
            snake: VecDeque::new(),
            food: Point { x: 1, y: 1 },
            direction: GameInput::Right,
            queued_direction: GameInput::Right,
            state: GameState::Ready,
            score: 0,
            speed: 7.0,
            last_step: Instant::now(),
            random_state: 0x454c_5445_524d_5043,
        };
        game.reset();
        game
    }

    pub fn reset(&mut self) {
        self.snake.clear();
        let center = Point {
            x: self.columns / 2,
            y: self.rows / 2,
        };
        for offset in (0..4).rev() {
            self.snake.push_back(Point {
                x: center.x - offset,
                y: center.y,
            });
        }
        self.direction = GameInput::Right;
        self.queued_direction = GameInput::Right;
        self.state = GameState::Ready;
        self.score = 0;
        self.last_step = Instant::now();
        self.place_food();
    }

    pub fn play(&mut self, now: Instant) {
        if self.state == GameState::GameOver {
            self.reset();
        }
        self.state = GameState::Running;
        self.last_step = now;
    }

    pub fn pause(&mut self) {
        if self.state == GameState::Running {
            self.state = GameState::Paused;
        }
    }

    pub fn handle_input(&mut self, input: GameInput) {
        if !is_opposite(self.direction, input) {
            self.queued_direction = input;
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
        self.step();
        Some(self.render_frame())
    }

    pub fn render_frame(&self) -> Frame {
        let mut frame = Frame::blank(self.width, self.height);
        draw_border(&mut frame);

        draw_food(&mut frame, self.food);
        for (index, segment) in self.snake.iter().enumerate() {
            let padding = if index + 1 == self.snake.len() { 2 } else { 4 };
            fill_rect(
                &mut frame,
                segment.x * CELL_SIZE + padding,
                segment.y * CELL_SIZE + padding,
                CELL_SIZE - padding * 2,
                CELL_SIZE - padding * 2,
            );
        }

        if self.state == GameState::GameOver {
            let center_x = self.width / 2;
            let center_y = self.height / 2;
            for offset in 0..42 {
                frame.set_pixel(center_x - 21 + offset, center_y - 21 + offset, true);
                frame.set_pixel(center_x + 20 - offset, center_y - 21 + offset, true);
            }
        }
        frame
    }

    pub fn state(&self) -> GameState {
        self.state
    }

    pub fn score(&self) -> u32 {
        self.score
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed.clamp(2.0, 20.0);
    }

    fn step(&mut self) {
        self.direction = self.queued_direction;
        let Some(head) = self.snake.back().copied() else {
            self.state = GameState::GameOver;
            return;
        };
        let next = match self.direction {
            GameInput::Up => Point {
                x: head.x,
                y: head.y.saturating_sub(1),
            },
            GameInput::Down => Point {
                x: head.x,
                y: head.y + 1,
            },
            GameInput::Left => Point {
                x: head.x.saturating_sub(1),
                y: head.y,
            },
            GameInput::Right => Point {
                x: head.x + 1,
                y: head.y,
            },
        };

        let hit_wall = next.x == 0
            || next.y == 0
            || next.x >= self.columns.saturating_sub(1)
            || next.y >= self.rows.saturating_sub(1);
        if hit_wall || self.snake.contains(&next) {
            self.state = GameState::GameOver;
            return;
        }

        self.snake.push_back(next);
        if next == self.food {
            self.score = self.score.saturating_add(10);
            self.place_food();
        } else {
            self.snake.pop_front();
        }
    }

    fn place_food(&mut self) {
        let playable_columns = self.columns.saturating_sub(2).max(1);
        let playable_rows = self.rows.saturating_sub(2).max(1);
        for _ in 0..self.columns * self.rows {
            let x = 1 + self.next_random() as usize % playable_columns;
            let y = 1 + self.next_random() as usize % playable_rows;
            let candidate = Point { x, y };
            if !self.snake.contains(&candidate) {
                self.food = candidate;
                return;
            }
        }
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

fn is_opposite(current: GameInput, next: GameInput) -> bool {
    matches!(
        (current, next),
        (GameInput::Up, GameInput::Down)
            | (GameInput::Down, GameInput::Up)
            | (GameInput::Left, GameInput::Right)
            | (GameInput::Right, GameInput::Left)
    )
}

fn draw_border(frame: &mut Frame) {
    for x in 0..frame.width {
        for offset in 0..2 {
            frame.set_pixel(x, offset, true);
            frame.set_pixel(x, frame.height - 1 - offset, true);
        }
    }
    for y in 0..frame.height {
        for offset in 0..2 {
            frame.set_pixel(offset, y, true);
            frame.set_pixel(frame.width - 1 - offset, y, true);
        }
    }
}

fn draw_food(frame: &mut Frame, food: Point) {
    let center_x = food.x * CELL_SIZE + CELL_SIZE / 2;
    let center_y = food.y * CELL_SIZE + CELL_SIZE / 2;
    for offset in 3..CELL_SIZE - 3 {
        frame.set_pixel(food.x * CELL_SIZE + offset, center_y, true);
        frame.set_pixel(center_x, food.y * CELL_SIZE + offset, true);
    }
}

fn fill_rect(frame: &mut Frame, x: usize, y: usize, width: usize, height: usize) {
    for pixel_y in y..(y + height).min(frame.height) {
        for pixel_x in x..(x + width).min(frame.width) {
            frame.set_pixel(pixel_x, pixel_y, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{GameInput, GameState, SnakeGame};

    #[test]
    fn snake_renders_a_complete_binary_frame() {
        let game = SnakeGame::new(640, 400);
        let frame = game.render_frame();
        assert_eq!((frame.width, frame.height), (640, 400));
        assert!(frame.pixels.iter().all(|pixel| matches!(pixel, 0 | 1)));
        assert!(frame.pixels.contains(&1));
    }

    #[test]
    fn snake_moves_only_after_its_step_interval() {
        let now = Instant::now();
        let mut game = SnakeGame::new(640, 400);
        game.play(now);
        game.handle_input(GameInput::Down);
        assert!(game.tick(now + Duration::from_millis(20)).is_none());
        assert!(game.tick(now + Duration::from_millis(200)).is_some());
        assert_eq!(game.state(), GameState::Running);
    }
}
