//! A compact monochrome Pac-Man-style game for the 640×400 EL framebuffer.

use std::time::Instant;

use font8x8::{BASIC_FONTS, UnicodeFonts};

use super::{GameInput, GameState, Point, fill_rect, is_opposite};
use crate::domain::frame::Frame;

const MAP_WIDTH: usize = 28;
const MAP_HEIGHT: usize = 29;
const CELL_SIZE: usize = 13;
const MAP: [&str; MAP_HEIGHT] = [
    "############################",
    "#............##............#",
    "#.####.#####.##.#####.####.#",
    "#o####.#####.##.#####.####o#",
    "#.####.#####.##.#####.####.#",
    "#..........................#",
    "#.####.##.########.##.####.#",
    "#.####.##.########.##.####.#",
    "#......##....##....##......#",
    "######.#####.##.#####.######",
    "######.#####.##.#####.######",
    "######.##..........##.######",
    "######.##.###--###.##.######",
    "######.##.#      #.##.######",
    "..........#      #..........",
    "######.##.#      #.##.######",
    "######.##.########.##.######",
    "######.##..........##.######",
    "######.##.########.##.######",
    "#............##............#",
    "#.####.#####.##.#####.####.#",
    "#o..##................##..o#",
    "###.##.##.########.##.##.###",
    "###.##.##.########.##.##.###",
    "#......##....##....##......#",
    "#.##########.##.##########.#",
    "#.##########.##.##########.#",
    "#..........................#",
    "############################",
];

const PACMAN_START: Point = Point { x: 13, y: 21 };
const GHOST_STARTS: [Point; 4] = [
    Point { x: 12, y: 14 },
    Point { x: 13, y: 14 },
    Point { x: 14, y: 14 },
    Point { x: 15, y: 14 },
];

#[derive(Clone, Copy)]
struct Ghost {
    position: Point,
    spawn: Point,
    direction: GameInput,
}

pub struct PacManGame {
    width: usize,
    height: usize,
    pellets: Vec<bool>,
    power_pellets: Vec<bool>,
    pacman: Point,
    direction: GameInput,
    queued_direction: GameInput,
    ghosts: [Ghost; 4],
    state: GameState,
    score: u32,
    lives: u8,
    speed: f64,
    frightened_steps: u16,
    animation_open: bool,
    last_step: Instant,
    random_state: u64,
}

impl PacManGame {
    pub fn new(width: usize, height: usize) -> Self {
        let ghosts = GHOST_STARTS.map(|spawn| Ghost {
            position: spawn,
            spawn,
            direction: GameInput::Left,
        });
        let mut game = Self {
            width,
            height,
            pellets: vec![false; MAP_WIDTH * MAP_HEIGHT],
            power_pellets: vec![false; MAP_WIDTH * MAP_HEIGHT],
            pacman: PACMAN_START,
            direction: GameInput::Left,
            queued_direction: GameInput::Left,
            ghosts,
            state: GameState::Ready,
            score: 0,
            lives: 3,
            speed: 8.0,
            frightened_steps: 0,
            animation_open: true,
            last_step: Instant::now(),
            random_state: 0x5041_434d_414e_454c,
        };
        game.reset();
        game
    }

    pub fn reset(&mut self) {
        self.pellets.fill(false);
        self.power_pellets.fill(false);
        for (y, row) in MAP.iter().enumerate() {
            for (x, tile) in row.as_bytes().iter().copied().enumerate() {
                let index = y * MAP_WIDTH + x;
                self.pellets[index] = tile == b'.';
                self.power_pellets[index] = tile == b'o';
            }
        }
        self.score = 0;
        self.lives = 3;
        self.frightened_steps = 0;
        self.state = GameState::Ready;
        self.reset_actors();
        self.last_step = Instant::now();
    }

    pub fn play(&mut self, now: Instant) {
        if matches!(self.state, GameState::GameOver | GameState::Won) {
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
        self.queued_direction = input;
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
        let map_pixel_width = MAP_WIDTH * CELL_SIZE;
        let map_pixel_height = MAP_HEIGHT * CELL_SIZE;
        let origin_x = (self.width - map_pixel_width) / 2;
        let origin_y = (self.height - map_pixel_height) / 2;

        for (y, row) in MAP.iter().enumerate() {
            for (x, tile) in row.as_bytes().iter().copied().enumerate() {
                let pixel_x = origin_x + x * CELL_SIZE;
                let pixel_y = origin_y + y * CELL_SIZE;
                match tile {
                    b'#' => fill_rect(
                        &mut frame,
                        pixel_x + 1,
                        pixel_y + 1,
                        CELL_SIZE - 2,
                        CELL_SIZE - 2,
                    ),
                    b'-' => fill_rect(&mut frame, pixel_x + 1, pixel_y + 6, CELL_SIZE - 2, 2),
                    _ => {}
                }

                let index = y * MAP_WIDTH + x;
                let center_x = pixel_x + CELL_SIZE / 2;
                let center_y = pixel_y + CELL_SIZE / 2;
                if self.power_pellets[index] {
                    draw_filled_circle(&mut frame, center_x, center_y, 4, true);
                } else if self.pellets[index] {
                    fill_rect(&mut frame, center_x - 1, center_y - 1, 3, 3);
                }
            }
        }

        draw_pacman(
            &mut frame,
            origin_x + self.pacman.x * CELL_SIZE + CELL_SIZE / 2,
            origin_y + self.pacman.y * CELL_SIZE + CELL_SIZE / 2,
            self.direction,
            self.animation_open,
        );
        for (index, ghost) in self.ghosts.iter().enumerate() {
            draw_ghost(
                &mut frame,
                origin_x + ghost.position.x * CELL_SIZE + CELL_SIZE / 2,
                origin_y + ghost.position.y * CELL_SIZE + CELL_SIZE / 2,
                index,
                self.frightened_steps > 0,
            );
        }

        draw_text(&mut frame, "PAC-MAN", 8, 18, 1);
        draw_text(&mut frame, "SCORE", 8, 46, 1);
        draw_text(&mut frame, &format!("{:05}", self.score), 8, 60, 1);
        draw_text(&mut frame, "LIVES", 8, 92, 1);
        for life in 0..self.lives {
            draw_filled_circle(&mut frame, 14 + usize::from(life) * 16, 118, 5, true);
        }
        draw_text(&mut frame, self.state.label(), 8, 350, 1);
        frame
    }

    pub fn state(&self) -> GameState {
        self.state
    }

    pub fn score(&self) -> u32 {
        self.score
    }

    pub fn lives(&self) -> u8 {
        self.lives
    }

    pub fn remaining_pellets(&self) -> usize {
        self.pellets.iter().filter(|pellet| **pellet).count()
            + self.power_pellets.iter().filter(|pellet| **pellet).count()
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed.clamp(3.0, 16.0);
    }

    fn step(&mut self) {
        if self.can_move(self.pacman, self.queued_direction, false) {
            self.direction = self.queued_direction;
        }
        if self.can_move(self.pacman, self.direction, false) {
            self.pacman = next_point(self.pacman, self.direction);
        }
        self.animation_open = !self.animation_open;

        let index = self.pacman.y * MAP_WIDTH + self.pacman.x;
        if self.pellets[index] {
            self.pellets[index] = false;
            self.score = self.score.saturating_add(10);
        }
        if self.power_pellets[index] {
            self.power_pellets[index] = false;
            self.score = self.score.saturating_add(50);
            self.frightened_steps = 48;
        }

        for ghost_index in 0..self.ghosts.len() {
            self.move_ghost(ghost_index);
        }
        self.resolve_collisions();
        self.frightened_steps = self.frightened_steps.saturating_sub(1);
        if self.remaining_pellets() == 0 {
            self.state = GameState::Won;
        }
    }

    fn move_ghost(&mut self, ghost_index: usize) {
        let ghost = self.ghosts[ghost_index];
        let mut candidates = [GameInput::Up; 4];
        let mut candidate_count = 0;
        for direction in [
            GameInput::Up,
            GameInput::Left,
            GameInput::Down,
            GameInput::Right,
        ] {
            if self.can_move(ghost.position, direction, true)
                && (!is_opposite(ghost.direction, direction) || candidate_count == 0)
            {
                candidates[candidate_count] = direction;
                candidate_count += 1;
            }
        }
        if candidate_count == 0 {
            return;
        }

        let random = self.next_random() as usize;
        let frightened = self.frightened_steps > 0;
        let mut selected = candidates[random % candidate_count];
        let mut selected_distance = if frightened { 0 } else { usize::MAX };
        for direction in candidates[..candidate_count].iter().copied() {
            let point = next_point(ghost.position, direction);
            let distance = point.x.abs_diff(self.pacman.x) + point.y.abs_diff(self.pacman.y);
            if (frightened && distance > selected_distance)
                || (!frightened && distance < selected_distance)
            {
                selected = direction;
                selected_distance = distance;
            }
        }
        self.ghosts[ghost_index].direction = selected;
        self.ghosts[ghost_index].position = next_point(ghost.position, selected);
    }

    fn resolve_collisions(&mut self) {
        for ghost in &mut self.ghosts {
            if ghost.position != self.pacman {
                continue;
            }
            if self.frightened_steps > 0 {
                self.score = self.score.saturating_add(200);
                ghost.position = ghost.spawn;
                ghost.direction = GameInput::Left;
                continue;
            }
            self.lives = self.lives.saturating_sub(1);
            if self.lives == 0 {
                self.state = GameState::GameOver;
            } else {
                self.reset_actors();
            }
            break;
        }
    }

    fn reset_actors(&mut self) {
        self.pacman = PACMAN_START;
        self.direction = GameInput::Left;
        self.queued_direction = GameInput::Left;
        for (ghost, spawn) in self.ghosts.iter_mut().zip(GHOST_STARTS) {
            ghost.position = spawn;
            ghost.spawn = spawn;
            ghost.direction = GameInput::Left;
        }
    }

    fn can_move(&self, position: Point, direction: GameInput, ghost: bool) -> bool {
        let next = next_point(position, direction);
        let tile = MAP[next.y].as_bytes()[next.x];
        tile != b'#' && (ghost || tile != b'-')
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

fn next_point(point: Point, direction: GameInput) -> Point {
    match direction {
        GameInput::Up => Point {
            x: point.x,
            y: point.y.saturating_sub(1),
        },
        GameInput::Down => Point {
            x: point.x,
            y: (point.y + 1).min(MAP_HEIGHT - 1),
        },
        GameInput::Left => Point {
            x: if point.x == 0 {
                MAP_WIDTH - 1
            } else {
                point.x - 1
            },
            y: point.y,
        },
        GameInput::Right => Point {
            x: (point.x + 1) % MAP_WIDTH,
            y: point.y,
        },
    }
}

fn draw_pacman(
    frame: &mut Frame,
    center_x: usize,
    center_y: usize,
    direction: GameInput,
    mouth_open: bool,
) {
    draw_filled_circle(frame, center_x, center_y, 6, true);
    if !mouth_open {
        return;
    }
    for dy in -4_i32..=4 {
        for dx in -4_i32..=4 {
            let (forward, sideways) = match direction {
                GameInput::Right => (dx, dy),
                GameInput::Left => (-dx, dy),
                GameInput::Up => (-dy, dx),
                GameInput::Down => (dy, dx),
            };
            if forward >= 0 && sideways.abs() <= forward {
                set_signed_pixel(frame, center_x, center_y, dx, dy, false);
            }
        }
    }
}

fn draw_ghost(frame: &mut Frame, center_x: usize, center_y: usize, index: usize, frightened: bool) {
    draw_filled_circle(frame, center_x, center_y - 1, 5, true);
    fill_rect(frame, center_x - 5, center_y - 1, 11, 7);
    for tooth in 0..3 {
        if (tooth + index).is_multiple_of(2) {
            fill_rect(frame, center_x - 5 + tooth * 4, center_y + 4, 2, 2);
        }
    }
    if frightened {
        set_signed_pixel(frame, center_x, center_y, -2, -2, false);
        set_signed_pixel(frame, center_x, center_y, 2, -2, false);
    } else {
        fill_rect(frame, center_x - 3, center_y - 3, 2, 3);
        fill_rect(frame, center_x + 2, center_y - 3, 2, 3);
    }
}

fn draw_filled_circle(frame: &mut Frame, center_x: usize, center_y: usize, radius: i32, on: bool) {
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy <= radius * radius {
                set_signed_pixel(frame, center_x, center_y, dx, dy, on);
            }
        }
    }
}

fn set_signed_pixel(
    frame: &mut Frame,
    center_x: usize,
    center_y: usize,
    dx: i32,
    dy: i32,
    on: bool,
) {
    let Some(x) = center_x.checked_add_signed(dx as isize) else {
        return;
    };
    let Some(y) = center_y.checked_add_signed(dy as isize) else {
        return;
    };
    frame.set_pixel(x, y, on);
}

fn draw_text(frame: &mut Frame, text: &str, x: usize, y: usize, scale: usize) {
    let mut cursor_x = x;
    for character in text.chars() {
        if let Some(glyph) = BASIC_FONTS.get(character.to_ascii_uppercase()) {
            for (glyph_y, row) in glyph.iter().copied().enumerate() {
                for glyph_x in 0..8 {
                    if row & (1 << glyph_x) != 0 {
                        fill_rect(
                            frame,
                            cursor_x + glyph_x * scale,
                            y + glyph_y * scale,
                            scale,
                            scale,
                        );
                    }
                }
            }
        }
        cursor_x += 8 * scale;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{GameInput, GameState, MAP, MAP_WIDTH, PacManGame};

    #[test]
    fn maze_has_the_expected_fixed_width() {
        assert!(MAP.iter().all(|row| row.len() == MAP_WIDTH));
    }

    #[test]
    fn pacman_renders_a_complete_binary_frame() {
        let game = PacManGame::new(640, 400);
        let frame = game.render_frame();
        assert_eq!((frame.width, frame.height), (640, 400));
        assert!(frame.pixels.iter().all(|pixel| matches!(pixel, 0 | 1)));
        assert!(frame.pixels.contains(&1));
        assert!(game.remaining_pellets() > 200);
    }

    #[test]
    fn pacman_moves_after_its_step_interval() {
        let now = Instant::now();
        let mut game = PacManGame::new(640, 400);
        game.play(now);
        game.handle_input(GameInput::Left);
        assert!(game.tick(now + Duration::from_millis(20)).is_none());
        assert!(game.tick(now + Duration::from_millis(200)).is_some());
        assert_eq!(game.state(), GameState::Running);
    }
}
