# ADR-009 — Git integration

Status: Accepted

Önerilen karar: dosya sistemi tek doğru kaynak kalır, git bir geçmiş ve yedek katmanıdır. `plugin:git` ve isteğe bağlı run sonu otomatik commit sunulur.

**Context.** Procedure ve log'ların sürüm geçmişi ve uzak yedeği değerlidir. Workspace'i yalnızca tek cihaz çalıştırır, çok cihazlı zamanlama kapsam dışıdır.

**Options.**

- Git'i depolama arka ucu yapmak: tek-yazar kuralını (ADR-007) ve local-first ilkesini karmaşıklaştırır.
- Git'i geçmiş ve yedek katmanı yapmak.
- Git desteği vermemek: kullanıcı kendisi yönetir.

**Decision.**

- `plugin:git`: commit ve push bir rutin adımı olarak çalışır, ADR-005 sözleşmesini kullanır.
- Workspace ayarı `git.auto_commit: off | on_run_end`. Açıksa her run bitince tek commit atılır, her event'te değil.
- Git kimlik bilgileri ADR-008'e göre keychain'den gelir.
- rusqlite index ve önbellek dosyaları varsayılan `.gitignore` ile dışarıda tutulur.

**Consequences.**

- Tek runner cihaz kuralı sayesinde git bir kilit veya senkron mekanizması gibi kullanılmaz.
- `auto_commit` sırasındaki commit veya push hatası run'ı başarısız yapmaz; ayrı bir `warning` event'i üretir. Buna karşılık bir `plugin:git` adımında push hatası, her adım hatası gibi adımı `failed` yapar.

**Laz'ın kararı gereken nokta.** `git.auto_commit` varsayılan olarak kapalı mı olsun?

-Evet varsayılan olarak kapalı olsun ve dediğin gibi İsteğe bağlı bir geçmiş ve yedek planı olsun.

**Karar (2026-12-11).** `git.auto_commit` varsayılan olarak `off`. Git, kullanıcının isteğe bağlı açtığı bir geçmiş ve yedek katmanıdır.

**Uygulama notu (2026-12-16, adım 6c).**

- `plugin:git` ve `auto_commit` sistemdeki `git` programını kullanır; böylece kullanıcının git ayarları, hook'ları, SSH anahtarları ve credential helper'ı (macOS Keychain, Git Credential Manager, libsecret) geçerli olur. git, `plugin:shell` adımları gibi kendi süreç grubunda (Unix) veya Job Object'te (Windows) başlatılır; zaman aşımında çekirdek bütün ağacı öldürür.
- Kimlik bilgileri iki yoldan gelir: git'in kendi credential helper'ı veya SSH'si, ya da adımın `with.token` alanı (`${{ secrets.x }}`, ADR-008). Token git'e komut satırıyla değil ortam değişkeniyle (`GIT_CONFIG_*`, `http.<url>.extraHeader`) verilir ve maskelenir; yalnızca `https://` uzak depolarda kullanılır. git hiçbir şey sormaz (`GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`, `SSH_ASKPASS_REQUIRE=never`): kimlik bilgisi olmayan bir push bekleyip kalmaz, başarısız olur.
- Bir `plugin:git` adımının klasörü (`repo`) capability'lerin `write` klasörlerinden birinin içinde olmalıdır (ADR-004); `paths` bu klasörden dışarı çıkamaz ve olduğu gibi okunur (desen yok). Commit yalnızca `paths`'i alır: kullanıcının başka yerde stage ettiği değişiklikler stage'de kalır. `.thymbra/` hiçbir zaman commit edilmez.
- `auto_commit = "on_run_end"`: bir run bitince daemon workspace klasörünün tamamını (`.thymbra/` hariç, `.gitignore` geçerli) tek commit olarak atar: `Thymbra: <procedure id> <durum> (run <run id>)`. Workspace daha büyük bir deponun alt klasörü olabilir; yalnızca workspace klasörü commit edilir. Yeni `[git] push = false` ayarı `true` olunca commit'ten sonra `git push` çalışır (geçerli dal, upstream'ine). Commit'ler sırayla, birer birer atılır.
- Commit veya push hatası, run bittikten sonra log'un sonuna bir `warning` olarak yazılır. Bu yüzden `warning`, run'ın son event'inden sonra gelebilen tek event'tir; run'ın sonucunu değiştirmez (`docs/spec/run-log.md`).
- Bilinen sınırlama: zaman aşımında veya iptalde öldürülen bir git `.git/index.lock` bırakabilir; git, bu dosya silinene kadar commit atmaz.
