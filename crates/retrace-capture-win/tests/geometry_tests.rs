use retrace_capture_win::{CaptureSessionConfig, PictureArea, fit, output_size};

fn chosen_size(width: u32, height: u32) -> CaptureSessionConfig {
    CaptureSessionConfig {
        output_width: Some(width),
        output_height: Some(height),
        ..CaptureSessionConfig::default()
    }
}

#[test]
fn the_picture_starts_at_the_size_of_the_screen() {
    let config = CaptureSessionConfig::default();
    assert_eq!(output_size(&config, (2560, 1440), None), (2560, 1440));
    assert_eq!(output_size(&config, (1367, 769), None), (1366, 768));
}

#[test]
fn a_game_that_lowers_the_resolution_does_not_change_the_picture_size() {
    let config = CaptureSessionConfig::default();
    let current = Some((2560, 1440));
    assert_eq!(output_size(&config, (1920, 1080), current), (2560, 1440));
    assert_eq!(output_size(&config, (1280, 960), current), (2560, 1440));
    assert_eq!(output_size(&config, (2560, 1440), current), (2560, 1440));
}

#[test]
fn a_larger_screen_is_never_recorded_smaller_than_it_is() {
    let config = CaptureSessionConfig::default();
    let current = Some((1280, 960));
    assert_eq!(output_size(&config, (1920, 1080), current), (1920, 1080));
    // A turned screen is higher but not as wide.
    let current = Some((1920, 1080));
    assert_eq!(output_size(&config, (1080, 1920), current), (1080, 1920));
}

#[test]
fn a_size_chosen_in_the_settings_always_wins() {
    let config = chosen_size(1280, 720);
    assert_eq!(output_size(&config, (1920, 1080), None), (1280, 720));
    let current = Some((1280, 720));
    assert_eq!(output_size(&config, (3840, 2160), current), (1280, 720));
}

#[test]
fn a_screen_of_the_same_shape_fills_the_picture() {
    let full = PictureArea {
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    };
    for screen in [(1920, 1080), (2560, 1440), (1280, 720), (1366, 768)] {
        assert_eq!(fit(screen, (1920, 1080)), full, "{screen:?}");
    }
}

#[test]
fn a_screen_of_another_shape_is_centered_and_not_stretched() {
    let four_by_three = PictureArea {
        left: 240,
        top: 0,
        width: 1440,
        height: 1080,
    };
    assert_eq!(fit((1280, 960), (1920, 1080)), four_by_three);
    let ultrawide = PictureArea {
        left: 0,
        top: 138,
        width: 1920,
        height: 804,
    };
    assert_eq!(fit((3440, 1440), (1920, 1080)), ultrawide);
}

#[test]
fn the_screen_always_lies_on_even_pixels_inside_the_picture() {
    let sizes = [1, 2, 640, 769, 1024, 1366, 1440, 2560, 7680];
    for screen_w in sizes {
        for screen_h in sizes {
            for target in [(2, 2), (1080, 1920), (1366, 768), (1920, 1080)] {
                let area = fit((screen_w, screen_h), target);
                let case = format!("{screen_w}x{screen_h} in {target:?}: {area:?}");
                assert!(area.width >= 2 && area.height >= 2, "{case}");
                assert!(area.left + area.width <= target.0, "{case}");
                assert!(area.top + area.height <= target.1, "{case}");
                for value in [area.left, area.top, area.width, area.height] {
                    assert_eq!(value % 2, 0, "{case}");
                }
            }
        }
    }
}
