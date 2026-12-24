use super::*;

#[cfg(not(windows))]
#[test]
fn normalize_file_url() {
    let input = "file:///tmp/example.png";
    let result = normalize_pasted_path(input).expect("should parse file URL");
    assert_eq!(result, PathBuf::from("/tmp/example.png"));
}

#[test]
fn normalize_file_url_windows() {
    let input = r"C:\Temp\example.png";
    let result = normalize_pasted_path(input).expect("should parse file URL");
    #[cfg(target_os = "linux")]
    let expected = if is_probably_wsl()
        && let Some(converted) = convert_windows_path_to_wsl(input)
    {
        converted
    } else {
        PathBuf::from(r"C:\Temp\example.png")
    };
    #[cfg(not(target_os = "linux"))]
    let expected = PathBuf::from(r"C:\Temp\example.png");
    assert_eq!(result, expected);
}

#[test]
fn normalize_shell_escaped_single_path() {
    let input = "/home/user/My\\ File.png";
    let result = normalize_pasted_path(input).expect("should unescape shell-escaped path");
    assert_eq!(result, PathBuf::from("/home/user/My File.png"));
}

#[test]
fn normalize_simple_quoted_path_fallback() {
    let input = "\"/home/user/My File.png\"";
    let result = normalize_pasted_path(input).expect("should trim simple quotes");
    assert_eq!(result, PathBuf::from("/home/user/My File.png"));
}

#[test]
fn normalize_single_quoted_unix_path() {
    let input = "'/home/user/My File.png'";
    let result = normalize_pasted_path(input).expect("should trim single quotes via shlex");
    assert_eq!(result, PathBuf::from("/home/user/My File.png"));
}

#[test]
fn normalize_multiple_tokens_returns_none() {
    // Two tokens after shell splitting → not a single path
    let input = "/home/user/a\\ b.png /home/user/c.png";
    let result = normalize_pasted_path(input);
    assert!(result.is_none());
}

#[test]
fn pasted_image_format_png_jpeg_unknown() {
    assert_eq!(
        pasted_image_format(Path::new("/a/b/c.PNG")),
        EncodedImageFormat::Png
    );
    assert_eq!(
        pasted_image_format(Path::new("/a/b/c.jpg")),
        EncodedImageFormat::Jpeg
    );
    assert_eq!(
        pasted_image_format(Path::new("/a/b/c.JPEG")),
        EncodedImageFormat::Jpeg
    );
    assert_eq!(
        pasted_image_format(Path::new("/a/b/c")),
        EncodedImageFormat::Other
    );
    assert_eq!(
        pasted_image_format(Path::new("/a/b/c.webp")),
        EncodedImageFormat::Other
    );
}

#[test]
fn normalize_single_quoted_windows_path() {
    let input = r"'C:\\Users\\Alice\\My File.jpeg'";
    let unquoted = r"C:\\Users\\Alice\\My File.jpeg";
    let result = normalize_pasted_path(input).expect("should trim single quotes on windows path");
    #[cfg(target_os = "linux")]
    let expected = if is_probably_wsl()
        && let Some(converted) = convert_windows_path_to_wsl(unquoted)
    {
        converted
    } else {
        PathBuf::from(unquoted)
    };
    #[cfg(not(target_os = "linux"))]
    let expected = PathBuf::from(unquoted);
    assert_eq!(result, expected);
}

#[test]
fn normalize_double_quoted_windows_path() {
    let input = r#""C:\\Users\\Alice\\My File.jpeg""#;
    let unquoted = r"C:\\Users\\Alice\\My File.jpeg";
    let result = normalize_pasted_path(input).expect("should trim double quotes on windows path");
    #[cfg(target_os = "linux")]
    let expected = if is_probably_wsl()
        && let Some(converted) = convert_windows_path_to_wsl(unquoted)
    {
        converted
    } else {
        PathBuf::from(unquoted)
    };
    #[cfg(not(target_os = "linux"))]
    let expected = PathBuf::from(unquoted);
    assert_eq!(result, expected);
}

#[test]
fn normalize_unquoted_windows_path_with_spaces() {
    let input = r"C:\\Users\\Alice\\My Pictures\\example image.png";
    let result = normalize_pasted_path(input).expect("should accept unquoted windows path");
    #[cfg(target_os = "linux")]
    let expected = if is_probably_wsl()
        && let Some(converted) = convert_windows_path_to_wsl(input)
    {
        converted
    } else {
        PathBuf::from(r"C:\\Users\\Alice\\My Pictures\\example image.png")
    };
    #[cfg(not(target_os = "linux"))]
    let expected = PathBuf::from(r"C:\\Users\\Alice\\My Pictures\\example image.png");
    assert_eq!(result, expected);
}

#[test]
fn normalize_unc_windows_path() {
    let input = r"\\\\server\\share\\folder\\file.jpg";
    let result = normalize_pasted_path(input).expect("should accept UNC windows path");
    assert_eq!(
        result,
        PathBuf::from(r"\\\\server\\share\\folder\\file.jpg")
    );
}

#[test]
fn pasted_image_format_with_windows_style_paths() {
    assert_eq!(
        pasted_image_format(Path::new(r"C:\\a\\b\\c.PNG")),
        EncodedImageFormat::Png
    );
    assert_eq!(
        pasted_image_format(Path::new(r"C:\\a\\b\\c.jpeg")),
        EncodedImageFormat::Jpeg
    );
    assert_eq!(
        pasted_image_format(Path::new(r"C:\\a\\b\\noext")),
        EncodedImageFormat::Other
    );
}

#[cfg(target_os = "linux")]
#[test]
fn normalize_windows_path_in_wsl() {
    // This test only runs on actual WSL systems
    if !is_probably_wsl() {
        // Skip test if not on WSL
        return;
    }
    let input = r"C:\\Users\\Alice\\Pictures\\example image.png";
    let result = normalize_pasted_path(input).expect("should convert windows path on wsl");
    assert_eq!(
        result,
        PathBuf::from("/mnt/c/Users/Alice/Pictures/example image.png")
    );
}
