//! File-type icons from vscode-icons, packed in a single RGBA sprite atlas.

#[allow(dead_code)]
mod table {
    include!("file_icons_table.rs");
}

use egui::{Color32, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use table::*;

/// Loads the embedded 64×64 sprite atlas into an egui GPU texture once.
pub fn load_atlas(ctx: &egui::Context) -> TextureHandle {
    let bytes = include_bytes!("../assets/file_icons_atlas.png");
    let img = image::load_from_memory(bytes).expect("valid embedded file_icons_atlas.png").to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    ctx.load_texture("vscode-file-icons", color_image, TextureOptions::LINEAR)
}

/// Maps a file name to its icon index in the sprite atlas.
pub fn icon_index(name: &str) -> usize {
    let lower = name.to_lowercase();
    // 1. Exact special filenames
    match lower.as_str() {
        "cargo.toml" | "cargo.lock" => return FILE_TYPE_CARGO,
        "dockerfile" | ".dockerignore" | "docker-compose.yml" | "docker-compose.yaml" | "compose.yml" | "compose.yaml" => {
            return FILE_TYPE_DOCKER
        }
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitkeep" => return FILE_TYPE_GIT,
        "package.json" | "package-lock.json" | ".npmrc" => return FILE_TYPE_NPM,
        "yarn.lock" | ".yarnrc" | ".yarnrc.yml" => return FILE_TYPE_YARN,
        "pnpm-lock.yaml" | "pnpm-workspace.yaml" => return FILE_TYPE_PNPM,
        "cmakelists.txt" => return FILE_TYPE_CMAKE,
        "build.gradle" | "build.gradle.kts" | "settings.gradle" | "settings.gradle.kts" | "gradlew" => return FILE_TYPE_GRADLE,
        ".editorconfig" => return FILE_TYPE_EDITORCONFIG,
        ".eslintrc" | ".eslintrc.js" | ".eslintrc.cjs" | ".eslintrc.json" | "eslint.config.js" | "eslint.config.mjs" | "eslint.config.ts" => {
            return FILE_TYPE_ESLINT
        }
        ".prettierrc" | ".prettierrc.json" | ".prettierrc.yml" | "prettier.config.js" | "prettier.config.mjs" => {
            return FILE_TYPE_PRETTIER
        }
        "vite.config.js" | "vite.config.ts" | "vite.config.mjs" => return FILE_TYPE_VITE,
        "webpack.config.js" | "webpack.config.ts" => return FILE_TYPE_WEBPACK,
        "tailwind.config.js" | "tailwind.config.ts" | "tailwind.config.mjs" => return FILE_TYPE_TAILWIND,
        "license" | "license.txt" | "license.md" | "copying" => return FILE_TYPE_LICENSE,
        "makefile" | "gnumakefile" | "justfile" | "rakefile" | "procfile" => return FILE_TYPE_SHELL,
        ".zshrc" | ".bashrc" | ".bash_profile" | ".zprofile" | ".profile" => return FILE_TYPE_SHELL,
        _ => {}
    }
    if lower == ".env" || lower.starts_with(".env.") {
        return FILE_TYPE_DOTENV;
    }
    // 2. Multi-part extensions
    for (suffix, ic) in [
        (".tar.gz", FILE_TYPE_ZIP),
        (".tar.bz2", FILE_TYPE_ZIP),
        (".tar.xz", FILE_TYPE_ZIP),
        (".tar.zst", FILE_TYPE_ZIP),
        (".d.ts", FILE_TYPE_TYPESCRIPT),
        (".d.mts", FILE_TYPE_TYPESCRIPT),
    ] {
        if lower.ends_with(suffix) {
            return ic;
        }
    }
    // 3. Single extension
    let Some((_, ext)) = lower.rsplit_once('.') else {
        return DEFAULT_FILE;
    };
    match ext {
        "rs" => FILE_TYPE_RUST,
        "js" | "mjs" | "cjs" => FILE_TYPE_JS,
        "jsx" => FILE_TYPE_REACTJS,
        "ts" | "mts" | "cts" => FILE_TYPE_TYPESCRIPT,
        "tsx" => FILE_TYPE_REACTTS,
        "py" | "pyw" | "pyi" => FILE_TYPE_PYTHON,
        "go" => FILE_TYPE_GO,
        "c" => FILE_TYPE_C,
        "cc" | "cpp" | "cxx" | "mm" => FILE_TYPE_CPP,
        "h" | "hh" | "hpp" | "hxx" => FILE_TYPE_CHEADER,
        "swift" => FILE_TYPE_SWIFT,
        "java" | "jar" | "class" => FILE_TYPE_JAVA,
        "kt" | "kts" => FILE_TYPE_KOTLIN,
        "rb" | "erb" | "gemspec" => FILE_TYPE_RUBY,
        "php" => FILE_TYPE_PHP,
        "cs" | "csx" => FILE_TYPE_CSHARP,
        "lua" => FILE_TYPE_LUA,
        "r" | "rmd" => FILE_TYPE_R,
        "scala" | "sc" => FILE_TYPE_SCALA,
        "zig" => FILE_TYPE_ZIG,
        "ex" | "exs" => FILE_TYPE_ELIXIR,
        "hs" | "lhs" => FILE_TYPE_HASKELL,
        "sh" | "bash" | "zsh" | "fish" | "command" => FILE_TYPE_SHELL,
        "ps1" | "psm1" | "psd1" => FILE_TYPE_POWERSHELL,
        "bat" | "cmd" => FILE_TYPE_BAT,
        "wasm" | "wat" => FILE_TYPE_WASM,
        "html" | "htm" | "xhtml" => FILE_TYPE_HTML,
        "css" => FILE_TYPE_CSS,
        "scss" | "sass" | "less" => FILE_TYPE_SCSS,
        "vue" => FILE_TYPE_VUE,
        "svelte" => FILE_TYPE_SVELTE,
        "json" | "jsonc" | "json5" | "jsonl" => FILE_TYPE_JSON,
        "toml" => FILE_TYPE_TOML,
        "yml" | "yaml" => FILE_TYPE_YAML,
        "xml" | "plist" | "xhtml2" | "csproj" => FILE_TYPE_XML,
        "ini" | "cfg" => FILE_TYPE_INI,
        "conf" | "config" => FILE_TYPE_CONFIG,
        "env" => FILE_TYPE_DOTENV,
        "sql" => FILE_TYPE_SQL,
        "sqlite" | "sqlite3" => FILE_TYPE_SQLITE,
        "db" => FILE_TYPE_DB,
        "graphql" | "gql" => FILE_TYPE_GRAPHQL,
        "proto" => FILE_TYPE_PROTOBUF,
        "diff" | "patch" => FILE_TYPE_DIFF,
        "log" => FILE_TYPE_LOG,
        "md" | "markdown" | "mdx" => FILE_TYPE_MARKDOWN,
        "txt" | "rtf" => FILE_TYPE_TEXT,
        "csv" | "tsv" => FILE_TYPE_CSV,
        "pdf" => FILE_TYPE_PDF,
        "doc" | "docx" | "pages" => FILE_TYPE_WORD,
        "xls" | "xlsx" | "numbers" => FILE_TYPE_EXCEL,
        "ppt" | "pptx" | "key" => FILE_TYPE_POWERPOINT,
        "tex" | "sty" | "bib" => FILE_TYPE_TEX,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "tiff" | "tif" | "bmp" | "ico" | "icns" | "avif" => {
            FILE_TYPE_IMAGE
        }
        "svg" => FILE_TYPE_SVG,
        "psd" => FILE_TYPE_PHOTOSHOP,
        "mp3" | "wav" | "m4a" | "flac" | "aac" | "ogg" | "aiff" => FILE_TYPE_AUDIO,
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" => FILE_TYPE_VIDEO,
        "ttf" | "otf" | "woff" | "woff2" => FILE_TYPE_FONT,
        "zip" | "gz" | "tar" | "tgz" | "7z" | "rar" | "bz2" | "xz" | "zst" | "dmg" | "pkg" | "iso" => FILE_TYPE_ZIP,
        "bin" | "exe" | "dll" | "so" | "dylib" | "o" | "a" => FILE_TYPE_BINARY,
        "scpt" | "applescript" => FILE_TYPE_APPLESCRIPT,
        "pem" | "pub" | "ppk" | "p12" | "pfx" => FILE_TYPE_KEY,
        "crt" | "cer" | "der" => FILE_TYPE_CERT,
        "tf" | "tfvars" | "hcl" => FILE_TYPE_TERRAFORM,
        "nix" => FILE_TYPE_NIX,
        "cmake" => FILE_TYPE_CMAKE,
        "gradle" => FILE_TYPE_GRADLE,
        _ => DEFAULT_FILE,
    }
}

/// Paints the vscode-icons file icon centered at `center` with edge length `size`.
pub fn paint(painter: &egui::Painter, tex: &TextureHandle, center: Pos2, size: f32, name: &str) {
    let idx = icon_index(name).min(ICON_COUNT - 1);
    let col = idx % ATLAS_COLS;
    let row = idx / ATLAS_COLS;
    let w = (ATLAS_COLS * ATLAS_CELL) as f32;
    let h = (ATLAS_ROWS * ATLAS_CELL) as f32;
    let half_px_u = 0.5 / w;
    let half_px_v = 0.5 / h;
    let u0 = (col * ATLAS_CELL) as f32 / w + half_px_u;
    let u1 = ((col + 1) * ATLAS_CELL) as f32 / w - half_px_u;
    let v0 = (row * ATLAS_CELL) as f32 / h + half_px_v;
    let v1 = ((row + 1) * ATLAS_CELL) as f32 / h - half_px_v;
    let uv = Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u1, v1));
    let rect = Rect::from_center_size(center, Vec2::splat(size));
    painter.image(tex.id(), rect, uv, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_file_types() {
        assert_eq!(icon_index("Cargo.toml"), FILE_TYPE_CARGO);
        assert_eq!(icon_index("main.rs"), FILE_TYPE_RUST);
        assert_eq!(icon_index("backup.tar.gz"), FILE_TYPE_ZIP);
        assert_eq!(icon_index("photo.PNG"), FILE_TYPE_IMAGE);
        assert_eq!(icon_index(".env.production"), FILE_TYPE_DOTENV);
        assert_eq!(icon_index("unknown_file.xyz123"), DEFAULT_FILE);
    }
}
