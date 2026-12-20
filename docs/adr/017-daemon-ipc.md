# ADR-017 — Daemon IPC

Status: Accepted (2026-12-13)

Karar: CLI komutları ve `thymbra mcp` süreci, çalışan daemon'a işletim sisteminin yerel IPC kanalıyla bağlanır: Unix'te socket dosyası, Windows'ta named pipe. Local HTTP yalnızca UI içindir. Daemon çalışmıyorsa salt okuyan komutlar onsuz çalışır, yazan komutlar daemon'u kendisi başlatır. `thymbra daemon install` daemon'u oturum açılışına kaydeder.

**Context.** Daemon workspace kilidini tutar ve log'ların tek yazarıdır (ADR-007). `thymbra complete …` gibi CLI komutları ve agent istemcisinin başlattığı `thymbra mcp` süreci kısa ömürlü, ayrı süreçlerdir; işi daemon'a iletmeleri gerekir.

**Options.**

- A) Her şey local HTTP üzerinden: tek yol, ama her komut token okur, daemon boyunca açık bir port kalır, tarayıcıdan erişim riski Host/Origin kontrollerine bağlıdır ve port çakışması daemon'u bulunamaz yapar.
- B) İşletim sisteminin IPC kanalı: erişimi işletim sistemi kısıtlar, token ve port yoktur, kanal workspace'ten bulunur. Bedeli ikinci bir bağlantı katmanıdır.

**Decision.** B.

- **Unix (macOS, Linux):** socket `.thymbra/daemon.sock`, izin `0600`, daemon oluşturur ve kapanırken siler. `.thymbra/` klasörü `0700` izinle oluşturulur. Linux'ta izin bind'den önce verilir; macOS bunu desteklemediği için orada bind'den hemen sonra verilir ve asıl koruma `0700` klasördür. Daemon ayrıca bağlanan sürecin kullanıcı kimliğini (peer euid) kontrol eder ve kendi kullanıcısı değilse bağlantıyı kapatır. Socket yolu işletim sistemi sınırını (macOS'ta ~104 bayt) aşarsa socket `$XDG_RUNTIME_DIR/thymbra/`, yoksa `/tmp/thymbra-<uid>/` (klasör `0700`) altına workspace yolunun hash'iyle açılır; gerçek yol `.thymbra/daemon.json` dosyasına yazılır.
- **Windows:** named pipe `\\.\pipe\thymbra-<workspace yolunun hash'i>`. Pipe'ın ACL'i yalnızca daemon'u çalıştıran kullanıcıya izin verir (SDDL `D:P(A;;GA;;;OW)`). Uzak istemciler reddedilir.
- **Protokol:** satır başına bir mesaj, JSON-RPC 2.0. MCP ile aynı çerçeve olduğu için aynı serde tipleri ve test araçları kullanılır. İlk mesaj bir el sıkışmadır: istemci ve daemon sürüm bildirir. Sürümler uyuşmazsa istemci açık bir hata verir ("daemon'u yeniden başlatın"); sessizce devam etmez.
- **Metotlar** çekirdeğin public API'sini birebir yansıtır (`docs/spec/interfaces.md`). `thymbra show --follow` ve `thymbra mcp` için event aboneliği vardır: daemon aynı event'leri SSE'ye ve IPC aboneliğine yollar.
- **Workspace bulma:** `--workspace <dir>`, yoksa `THYMBRA_WORKSPACE`, yoksa geçerli klasörden yukarı doğru ilk `thymbra.toml` (Cargo'nun `Cargo.toml` aramasına benzer).
- **Bayat socket:** bağlantı başarısızsa ve workspace kilidi boşsa socket bayattır; istemci siler. Kilit doluysa ama bağlantı kurulamıyorsa istemci açık bir hata verir, hiçbir şeyi silmez.
- **`thymbra mcp`:** stdio'da MCP konuşan, IPC'de daemon'a bağlanan ince bir çevirmendir. Kendi state'i yoktur. İnsan kararları (onay, ret, insan adımını tamamlama, yarım adımı çözme) MCP'ye açılmaz (`docs/spec/interfaces.md`).
- **Local HTTP** UI için kalır: loopback, token, Host/Origin kontrolü ve SSE (ADR-004, ADR-010).
- Crate: `interprocess` 2.4 (tokio). Workspace kilidi için ek crate gerekmez: `std::fs::File::try_lock`.

**Decision — daemon çalışmıyorken (2026-12-13).**

- **Salt okuyan komutlar** (`list`, `runs`, `show`, `validate`) daemon çalışıyorsa IPC'yi kullanır. Çalışmıyorsa dosyaları doğrudan okur. Kilit almaz ve hiçbir şey yazmaz; `.thymbra/` index'i de güncellenmez. Böylece aynı anda başlayan bir daemon'u engellemez.
- **Run başlatan veya ilerleten komutlar** (`run`, `complete`, `approve`, `reject`, `resolve`, `cancel`) ve `thymbra mcp`, daemon yoksa onu arka planda başlatır, socket hazır olana kadar en fazla birkaç saniye bekler ve işi IPC ile iletir. Böylece insan adımına gelen bir run, CLI kapanınca sahipsiz kalmaz. Başlatılan daemon'un çıktısı `.thymbra/daemon.log` dosyasına gider.
- **Yönetim komutları** (`init`, `new`, `approve-procedure`, `secret`, `plugin`, `migrate`) run state'ine dokunmaz ve daemon olmadan çalışır; daemon çalışıyorsa ona IPC ile haber verir. `migrate` daemon çalışırken reddedilir ve önce durdurulmasını ister.
- Daemon çalışmıyor ve kayıtlı da değilse `list` ve `validate` bir uyarı gösterir: zamanlanmış rutinler çalışmıyor.

**Decision — oturum açılışı (2026-12-13).**

- `thymbra daemon install` daemon'u geçerli workspace için, o kullanıcının oturum açılışına kaydeder. `uninstall` kaydı geri alır. Her workspace kendi daemon'una sahip olduğu için kayıt adı workspace yolunun hash'ini taşır.
  - macOS: `~/Library/LaunchAgents/` altında bir LaunchAgent (launchd).
  - Linux: `~/.config/systemd/user/` altında bir systemd user unit. Oturum açık değilken de çalışması için gereken `loginctl enable-linger` komutu kendiliğinden çalıştırılmaz, yalnızca önerilir.
  - Windows: Task Scheduler'da oturum açılışında çalışan bir görev.
- Kayıt yönetici yetkisi istemez; sistem geneline değil, yalnızca kullanıcıya yazılır.
- `thymbra daemon status` kaydın durumunu da gösterir.
- Tauri uygulaması (uygulama sırası 9) ilk açılışta kaydı önerir; kullanıcı reddedebilir.

**Consequences.**

- CLI hiçbir token veya port bilmez; erişim güvenliği dosya ve pipe izinlerine dayanır.
- IPC katmanı `thymbra-faces` içinde durur (ADR-016). Çekirdeği bilmez, yalnızca API çağrısı taşır.
- Test: iki çekirdek başlatma (ADR-007), bayat socket, sürüm uyuşmazlığı, uzun workspace yolu, daemon'u kendiliğinden başlatma (iki komut aynı anda başlatmaya çalışınca tek daemon kalmalı) ve daemon yokken okuma zorunlu testlerdir.
- `install` / `uninstall` üç işletim sisteminde CI'da kuru çalıştırma (`--dry-run`, üretilen dosyanın içeriği) ile test edilir; gerçek kayıt elle denenir.

**IPC spike (2026-12-13).** `spikes/ipc/` üç işletim sisteminde (GitHub Actions) çalıştırıldı; tüm kontroller geçti. Ayrıntılar `spikes/ipc/README.md` içinde.

- Bağlanma 40–255 µs, istek-cevap 23–48 µs, 4 MiB mesaj ve 50 eşzamanlı istemci sorunsuz.
- İkinci daemon kilit tarafından reddedildi. `kill -9` sonrası kilidi işletim sistemi bıraktı; yeni daemon bayat socket'in üstüne başladı.
- Uzun socket yolu çökme değil, açık bir hata verdi (Linux 108, macOS 104 bayt sınırı); yukarıdaki geri düşme yolu bu yüzden gerekli.
- macOS'ta bind öncesi socket izni desteklenmiyor; karar buna göre yukarıda düzeltildi.
- Denenemeyen: başka bir işletim sistemi kullanıcısının reddedilmesi (CI'da tek kullanıcı var). Elle denenecek.

**Uygulama notu (2026-12-13, adım 4c).**

- `.thymbra/daemon.json` yalnızca uzun socket yolunda değil, her zaman yazılır: pid, sürüm, endpoint ve başlama zamanı. İstemciler endpoint'i buradan okur; daemon kapanırken siler.
- Bayat socket'i istemci silmez, yalnızca kilidi alan daemon başlarken siler. İstemci silseydi, tam o anda başlayan yeni bir daemon'un socket'ini silebilirdi.
- `validate` daemon çalışırken de dosyaları doğrudan okur: diskteki dosyayı denetler.
- Sürüm uyuşmazlığında daemon o bağlantıda yalnızca `shutdown` kabul eder; böylece `thymbra daemon stop` her sürümde çalışır.
- Windows'ta bilinen kısıt: arka planda başlatılan daemon, onu başlatan komutun miras alınabilir handle'larını (stdout ve stderr pipe'ları dahil) alır; çıktısı pipe'a giden komut daemon kapanana kadar bekler. Kararlı Rust'ta handle geçirmeden süreç başlatılamıyor. 8. adımdan (`thymbra mcp`) önce çözülecek (`docs/spec/interfaces.md`).

**Uygulama notu (2026-12-14, adım 4d).**

- Windows'ta oturum açılışı görevi `thymbra.exe`'yi değil, yanındaki `thymbra-daemon.exe`'yi çalıştırır. `thymbra.exe` bir konsol programıdır ve oturum açılışında başlatılırsa daemon çalıştığı sürece bir pencere açık kalır. `thymbra-daemon.exe` penceresizdir (`windows_subsystem = "windows"`); `thymbra daemon run`'ı pencere açmadan başlatır, çıktısını `.thymbra/daemon.log`'a yönlendirir ve bitmesini bekler. `thymbra` crate'i bu yüzden iki program üretir.
- Kayıt daemon'u hemen başlatmaz, kaydı kaldırmak da durdurmaz; ikisi de `daemon start` ve `daemon stop` ile yapılır.
- macOS ve Linux kaydı, `install`'ı çalıştıran terminalin `PATH`'ini (ve ayarlıysa `THYMBRA_CONFIG_DIR`'ı) taşır. Böylece shell adımları `daemon start` ile başlatıldığındakiyle aynı programları bulur; launchd'nin varsayılan `PATH`'i çok kısadır.
- macOS'ta `KeepAlive` yoktur: `daemon stop` sonrası daemon bir sonraki oturuma kadar kapalı kalır. Linux'ta `Restart=on-failure` vardır, ama başka bir çekirdek çalıştığı için 3 koduyla çıkan daemon yeniden başlatılmaz.
- Daemon açılırken ortaya çıkan olaylar (yarım kalmış adımlar, geçersiz dosyalar, kaçırılan occurrence'lar için başlayan run'lar) motorda tutulur ve daemon bunları da bildirir (`Engine::take_early_events`).
- Gerçek kayıt CI'da denenmez: Linux runner'ında oturum yöneticisi yoktur, Windows'ta görev oluşturmak sistemi değiştirir. CI'da `--dry-run` çıktısı denetlenir; gerçek kayıt elle denenir.

**Uygulama notu (2026-12-16, adım 8a).**

- 4c'deki Windows kısıtı çözüldü. Komut, daemon'u başlatmadan önce kendi üç standart handle'ının (stdin, stdout, stderr) miras işaretini `SetHandleInformation` ile kaldırır. Böylece daemon bu pipe'ları almaz; `out=$(thymbra run x)` ve agent istemcisinin başlattığı `thymbra mcp` komut bitince kapanır.
- Bu, Thymbra'daki tek `unsafe` koddur (`crates/thymbra/src/connect.rs`). Workspace `unsafe`'i yasaklar (`forbid`); `thymbra` crate'i yalnızca bu fonksiyon için izin verebilsin diye `deny` kullanır. Kararlı Rust'ta `CommandExt::inherit_handles` henüz yoktur; çıkınca bu kod kaldırılabilir.
- Test: `crates/thymbra/tests/cli.rs`, `a_daemon_started_from_a_pipe_does_not_hold_it`. Düzeltme olmadan pipe 35 saniye açık kaldı.

**Uygulama notu (2026-12-20, daemon log'u).**

- Daemon log'unu (`.thymbra/daemon.log`) artık kendisi yazar ve boyutunu sınırlar: kullanıcının `settings.toml`'undaki `daemon_log_mb` (1–100 MB, varsayılan 1). Sınırı aşacak bir satır önce dosyayı `daemon.log.1` yapar (eskisinin yerine); log diskte en çok iki kat sınır kadar yer tutar. Daemon'u başlatan üç yol (arka planda `daemon start`, Windows'ta `thymbra-daemon.exe`, launchd ve systemd) aynı kodla döndürülür.
- Başlatıcılar daemon'un stderr'ini yine `daemon.log`'a yönlendirir; log açılmadan önceki hatalar için. Daemon bir satırı stderr'e de yazar, ama stderr log dosyasının kendisiyse yazmaz (`same-file` crate'i, `unsafe` olmadan): terminaldeki `daemon run` satırları görür, dosyada hiçbir satır iki kez çıkmaz. Panic'ler de log'a yazılır.
- `thymbra daemon log` dosyaları okur, daemon gerekmez: son satırlar, `--json --after <imleç>` ile yalnızca yeni satırlar (masaüstü uygulaması 2 sn'de bir böyle okur), `--clear` ile boşaltma, `--keep <MB>` ile sınır.
- Satırlar daemon'un yazdığı gibi kalır (bazıları Rust'ın `Debug` biçiminde); log tanı içindir, ayrıştırılacak bir biçim değildir.
