# Security model / Модель безопасности

[English README](README.md) · [Русский README](README.ru.md) · [Synchronization specification](SYNC.md)

## Security boundaries

Fernruf delegates SSH authentication, encryption and host-key verification to the system OpenSSH client. The application does not implement a replacement SSH cryptographic transport. Local configuration and the SSH agent are part of the trust boundary. Synchronization is opt-in and uses an encrypted container on a user-controlled SFTP server; SSH keys and credentials are excluded from that container.

The local databases are not encrypted by the synchronization passphrase. Protect the workstation, SSH configuration, agent and backups independently. An authenticated container is not a guarantee of availability or freshness. Version 0.6.1 uses local history to detect rollback; a fresh installation without that history cannot distinguish an old valid container from the latest one. A lock belonging to a lost client requires manual recovery after all clients are stopped. See [SYNC.md](SYNC.md) for the protocol and recovery procedure.

This is pre-1.0 software, not a certification or guarantee of security. Do not rely on it as the sole copy of critical data. The final independent audit is planned for 1.0.

## Reporting security issues

Please contact the maintainer privately through the [GitHub profile](https://github.com/dimadr) before disclosing exploitable details publicly. Do not include private keys, passwords, live credentials or unredacted production configuration. A dedicated disclosure channel has not yet been established.

## SSH и границы доверия

Соединения и проверку ключа хоста выполняет системный OpenSSH с `StrictHostKeyChecking=yes`. Доверяйте источникам пользовательского и системного SSH config, всем включаемым файлам и выбранному агенту. Настройки `Match exec`, `ProxyCommand` и `KnownHostsCommand` могут запускать локальные программы с правами пользователя. Даже вычисление эффективной конфигурации через `ssh -G` для разблокировки может выполнить `Match exec`. Источники доверенных ключей хостов определяет конфигурация OpenSSH.

Список карточек обнаруживает буквальные алиасы в пользовательском config. При импорте учитываются порядок файлов, маски и отрицания Host, а также Match all, host и originalhost. Импорт не выполняет команды. Включения, зависящие от exec, повторного прохода canonical/final, других динамических условий или подстановок в пути, могут потребовать ручного добавления алиаса. При подключении полную конфигурацию интерпретирует OpenSSH. Пределы одного импорта составляют 16 уровней Include, 256 прочитанных файлов, 1 МиБ на файл, 4 МиБ суммарно и 4096 шагов обхода путей.

Разблокировка добавляет только выбранный файловый IdentityFile в локальный агент из SSH_AUTH_SOCK. Интерфейс запрашивает явное подтверждение выбора и соблюдает AddKeysToAgent, включая запрет, срок и подтверждение использования. На macOS секрет вводится в локальном системном диалоге, на Linux нужен локальный ssh-askpass. Только ssh-add получает его через закрытый канал askpass. Другой IdentityAgent, аппаратные ключи и нестандартные подстановки IdentityFile могут потребовать собственного интерфейса агента. После разблокировки приложение отдельно проверяет доступ в BatchMode. Locked означает явный отказ OpenSSH в аутентификации с publickey. Неоднозначная ошибка даёт статус Unknown.

При закрытии терминала или таймауте приложение может завершить вспомогательные процессы в собственной Unix-группе SSH, пока владеет её исходным процессом. Отделившиеся процессы в других сессиях или группах управляются самостоятельно.
