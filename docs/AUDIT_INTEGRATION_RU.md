# План интеграции результатов аудита

Этот файл описывает изменения persistent-аудита в архиве Zap-GPUI. Он не заменяет
проверку Windows-сборки и не является разрешением запускать удаление на реальных
данных.

## Изменения

### `src/batch.rs`

* stale-lock cleanup больше не удаляет каталог очереди рекурсивно;
* lock сначала атомарно переименовывается в уникальное имя, а удаляются только
  committed-файлы с timestamp старше heartbeat stale-lock;
* добавлен bounded lock snapshot (payload + mtime), повторная проверка перед
  rename и проверка retired-файла после rename. При изменившемся heartbeat
  очередь не трогается, а lock по возможности возвращается на исходное имя;
* добавлены тесты сохранения новых записей и обнаружения изменения heartbeat;
* explicit GUI batch scope учитывает `--delete` (изменение в
  `src/bin/zapg/main.rs`), поэтому режимы Delete/Recycle/Shred не смешиваются.

Это уменьшает TOCTOU-окно, но не является межпроцессным advisory lock на Unix.
Для окончательной Windows-приёмки нужен запуск двух реальных процессов и
проверка поведения при остановке Explorer/worker в середине очереди.

### `src/settings.rs`

`Settings::save_to` пишет во временный файл и заменяет destination атомарно.
На Windows используется `MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`, потому
что обычный `std::fs::rename` не перезаписывает существующий файл. Добавлен тест
двух последовательных сохранений. `settings.ini` ограничен 64 KiB до парсинга,
чтобы повреждённый файл не мог вызвать неограниченное выделение памяти.

### `src/journal.rs`

Восстановление просроченного journal lock теперь проверяет PID владельца и
атомарно переименовывает orphan lock перед удалением. Живой процесс не лишается
lock после 30 секунд медленной записи. На Unix PID проверяется через `kill(pid, 0)`;
на Windows — через `OpenProcess`/`GetExitCodeProcess`.

## Порядок слияния

1. Взять актуальный рабочий tree и применить изменения `src/batch.rs`, затем
   `src/bin/zapg/main.rs`.
2. Отдельно применить `src/settings.rs` и `src/journal.rs`; они не требуют
   изменений в UI и могут быть слиты без конфликтов.
3. Если параллельная ветка изменила `batch.rs`, перенести helper
   `LockSnapshot`, обе проверки snapshot и тесты вручную, не возвращая
   `remove_dir_all(paths_dir)`.
4. После слияния обновить общий changelog и прогнать проверки ниже.

## Проверки

В среде подготовки отсутствуют `cargo`, `rustc` и `rustfmt`, поэтому здесь
выполнена только статическая проверка diff/архива. На Windows/MSVC выполнить:

```text
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked --no-fail-fast -- --test-threads=1
cargo build --workspace --release --locked
```

Для lock-части отдельно проверить два одновременно запущенных `zapw --batch`
с разными временными объектами, stale lock старше 30 секунд, живой worker,
сбой запуска worker и позднюю публикацию selection после ухода leader.
