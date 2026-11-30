# Tauri + SvelteKit + TypeScript

This template should help get you started developing with Tauri, SvelteKit and TypeScript in Vite.

## Recommended IDE Setup

[VS Code](https://code.visualstudio.com/) + [Svelte](https://marketplace.visualstudio.com/items?itemName=svelte.svelte-vscode) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer).

## SSH и границы доверия

Соединения и проверку ключа хоста выполняет системный OpenSSH с `StrictHostKeyChecking=yes`. Доверяйте источникам пользовательского и системного SSH config, всем включаемым файлам и выбранному агенту. Настройки `Match exec`, `ProxyCommand` и `KnownHostsCommand` могут запускать локальные программы с правами пользователя. Даже вычисление эффективной конфигурации через `ssh -G` для разблокировки может выполнить `Match exec`. Источники доверенных ключей хостов определяет конфигурация OpenSSH.

Список карточек обнаруживает буквальные алиасы в пользовательском config. При импорте учитываются порядок файлов, маски и отрицания Host, а также Match all, host и originalhost. Импорт не выполняет команды. Включения, зависящие от exec, повторного прохода canonical/final, других динамических условий или подстановок в пути, могут потребовать ручного добавления алиаса. При подключении полную конфигурацию интерпретирует OpenSSH. Пределы одного импорта составляют 16 уровней Include, 256 прочитанных файлов, 1 МиБ на файл, 4 МиБ суммарно и 4096 шагов обхода путей.

Разблокировка добавляет только выбранный файловый IdentityFile в локальный агент из SSH_AUTH_SOCK. Интерфейс запрашивает явное подтверждение выбора и соблюдает AddKeysToAgent, включая запрет, срок и подтверждение использования. На macOS секрет вводится в локальном системном диалоге, на Linux нужен локальный ssh-askpass. Только ssh-add получает его через закрытый канал askpass. Другой IdentityAgent, аппаратные ключи и нестандартные подстановки IdentityFile могут потребовать собственного интерфейса агента. После разблокировки приложение отдельно проверяет доступ в BatchMode. Locked означает явный отказ OpenSSH в аутентификации с publickey. Неоднозначная ошибка даёт статус Unknown.

При закрытии терминала или таймауте приложение может завершить вспомогательные процессы в собственной Unix-группе SSH, пока владеет её исходным процессом. Отделившиеся процессы в других сессиях или группах управляются самостоятельно.
