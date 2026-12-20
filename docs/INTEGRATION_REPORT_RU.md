# Объединённый интеграционный отчёт

Дата: 2026-12-14. Архив собран из persistent-аудита и доступных веток UX,
new-features и performance/security. Слияние делалось по файлам и diff, а не
копированием ветки целиком.

## Включено

### Persistent audit

* `src/batch.rs`: timestamp-aware stale cleanup, LockSnapshot CAS-проверки,
  сохранение новых committed records, no-follow/reparse защита каталогов и
  handoff-файлов, regression tests.
* `src/bin/zapg/main.rs`: `args.delete` включён в GUI batch scope.
* `src/settings.rs`: Windows `MoveFileExW` atomic replace, лимит settings.ini
  64 KiB, no-follow/reparse-safe load/save, повторное сохранение, относительные
  пути, oversized и symlink tests.
* `src/journal.rs`: PID-aware orphan lock recovery, атомарное retired rename,
  no-follow/reparse защита каталога/файла/чтения, tests.
* `docs/AUDIT_INTEGRATION_RU.md`, `docs/AGENT_REPORT_PERFORMANCE_SECURITY_V1.md`.

### UX/localization

* `src/bin/zapg/gpui_ui/views/settings_view.rs`: локализованная карточка 10
  горячих клавиш в настройках. Карточка сохранена рядом с новой настройкой
  Корзины.

### New features

* `src/recycle.rs`, `src/bin/zapg/app.rs`: кнопка открытия системной Корзины
  через Explorer, с явным `%WINDIR%\\explorer.exe` вместо доверия PATH.
* `src/bin/zapg/gpui_ui/views/settings_view.rs`: Behavior → Windows Recycle Bin
  → Open, локализованный статус.
* `src/bin/zapg/taskbar.rs`: indeterminate/marquee и paused состояния.
* `README.md`, `docs/NEW_FEATURES_REPORT.md`.

### Performance/security

* `src/shred.rs`: no-follow/reparse защита, identity checks до permission/write/
  unlink, symlink regression test.
* `src/protect.rs`: bounded registry value-name/data buffers и обработка
  `ERROR_MORE_DATA` без бесконечного retry.
* `src/trace.rs`: no-follow/reparse защита diagnostics path и rotation.

## Конфликты и решения

1. `src/batch.rs` расходился с performance/security ZIP: там была более старая
   версия `cleanup_stale_batch` с `remove_dir_all`. Она не копировалась. Взяты
   только file-level no-follow helpers/tests, поверх CAS-реализации persistent
   audit. Рекурсивное удаление очереди не возвращено.
2. `src/journal.rs` расходился с performance/security ZIP: сохранены PID-aware
   stale-lock проверки persistent-аудита, поверх них перенесены no-follow
   open/rotation helpers и symlink test.
3. `settings_view.rs` имел два независимых изменения в одном месте. Карточка
   shortcuts и строка Recycle Bin объединены вручную; ни одна из них не
   затирает другую.
4. `src/recycle.rs` получил небольшое дополнительное усиление: бинарник
   Explorer берётся из `%WINDIR%`, а не разрешается через PATH.

Неразрешённых конфликтов в рабочем дереве не осталось. Остаточные ограничения:
полный advisory lock для Unix и транзакционная запись Registry context menu
требуют отдельной Windows-приёмки и не подменялись рискованными экспериментами.

## Проверки

* Сравнение с `Zap-GPUI-source (2).zip`: изменены только перечисленные исходники,
  README и четыре документа.
* ZIP распаковывается и содержит 143 файла.
* Проверены отсутствие trailing whitespace и наличие regression tests по diff.
* `cargo`, `rustc`, `rustfmt` отсутствуют в среде. `cargo fmt`, Clippy, unit/
  integration tests и Windows/MSVC/COM-сборка не запускались. Перед выпуском
  выполните команды из `docs/AUDIT_INTEGRATION_RU.md`.
