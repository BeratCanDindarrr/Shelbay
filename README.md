# Shelbay

Windows x64 için Rust ve GPUI ile geliştirilmiş terminal ve Unity çalışma alanı. [MIT lisansı](LICENSE) ile dağıtılır.

## Kurulum

[GitHub Releases](https://github.com/BeratCanDindarrr/Shelbay/releases) üzerinden yayımlanan `Shelbay-Windows-x64.zip` paketini yazılabilir bir klasöre çıkar ve **Shelbay.exe** dosyasını aç. Terminal ve görevler için `newterminal-pty.exe`, `newterminal-worker.exe` ve `.local/check` klasörünü koru. C# denetimi için .NET 11 gerekir.

## Güncelleme

Shelbay açılırken kararlı sürümleri kontrol eder. **Ctrl+Shift+P** ile komut paletini açıp “Güncellemeleri denetle” veya “Beta sürümlerini de denetle” komutunu seçebilirsin. Beta tercihi tek denetim için geçerlidir.

İmzalı dağıtımda **Güncelle** paketi indirir. İmza doğrulandıktan sonra işlerini kaydet ve Shelbay'i kapat. Kurulumdan sonra uygulama yeniden açılır. Eski dosyalar `.local/backup-*` altında kalır. Kurulum hatalarını `.local/update-error.log` dosyasından inceleyebilirsin. Yerel kaynak derlemeleri ilk imzalı sürüm için GitHub sayfasını açar.

## Geliştirme

Rust stable MSVC, Visual Studio C++ derleme araçları ve .NET 11 SDK ile `build.cmd` çalıştır. `start.cmd` uygulamayı açar. `dev.cmd` geliştirme sırasında yeniden derlemeyi etkinleştirir.

## Sürüm yayımlama

İlk paket için normal Windows hesabında proje dizininden çalıştır.

```powershell
powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File tools/release.ps1 -NewKey
```

Sonraki paketlerde `-NewKey` kullanma. İmza anahtarı Windows hesabına bağlı olarak `%LOCALAPPDATA%\Shelbay\release-key.dpapi` içinde korunur. Anahtarı paylaşma. Anahtar kaybedilirse eski kurulumlar yeni anahtarla imzalanmış paketleri kabul etmez.

Sürümü `native/Cargo.toml`, `native/Cargo.lock` ve `native/shelbay.rc` içinde eşleştir. GitHub'da aynı sürüm etiketiyle (örneğin `v0.2.0`) bir Release oluştur. `.local/releases/v0.2.0/` içindeki ZIP ve ZIP.sig dosyalarını birlikte yükle. Beta için `v0.3.0-beta.1` biçimini ve GitHub ön sürüm seçeneğini kullan. Kaynak kodunu göndermek tek başına güncelleme yayımlamaz.
