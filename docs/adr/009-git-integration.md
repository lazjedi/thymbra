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
