//! Один раз: создать ключ админа.
//! Закрытая часть → папка данных Тумана (admin.key), открытая → src/admin_pub.rs.
//! Запуск: cargo run --example make_admin
use iroh::SecretKey;

fn main() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/admin_pub.rs");
    if std::fs::read_to_string(&src).map(|s| s.contains("ADMIN_PUBLIC_HEX") && !s.contains("\"\"")).unwrap_or(false)
        && std::env::args().nth(1).as_deref() != Some("--force")
    {
        eprintln!("Ключ админа уже есть. Новый ключ сделает недействительными все пропуска. Если точно надо: --force");
        std::process::exit(1);
    }
    let base = if cfg!(target_os = "windows") {
        std::path::PathBuf::from(std::env::var("APPDATA").unwrap())
    } else {
        std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("Library/Application Support")
    };
    let dir = base.join("Tuman");
    std::fs::create_dir_all(&dir).unwrap();
    let key = SecretKey::generate();
    std::fs::write(dir.join("admin.key"), key.to_bytes()).unwrap();
    std::fs::write(
        &src,
        format!(
            "//! Открытая часть ключа админа. Её можно показывать всем, закрытая лежит только у админа.\n\
             pub const ADMIN_PUBLIC_HEX: &str = \"{}\";\n",
            key.public()
        ),
    )
    .unwrap();
    println!("Готово. Закрытый ключ: {}", dir.join("admin.key").display());
}
