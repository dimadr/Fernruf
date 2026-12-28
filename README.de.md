# Fernruf

**Deine Server. Deine Schlüssel. Deine Infrastruktur.**

Ein leichtgewichtiger, Local-First-SSH-Client und Server-Manager für Systemadministratoren, Entwickler und Self-Hosting-Enthusiasten.

[English](README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md) · [Sicherheit](SECURITY.md) · [Synchronisierung](SYNC.md) · [Changelog](CHANGELOG.md) · [Website](https://dimadr.github.io/fernruf-site/de.html)

SSH-Terminals, Live-Servermetriken, historische Diagramme und ein Zwei-Fenster-SFTP-Dateimanager in einer einzigen Desktop-Anwendung. Basiert auf dem systemeigenen **OpenSSH** – nicht auf einem proprietären Verbindungsdienst. Alle Kernfunktionen sind auf **macOS**, **Windows** und **Linux** identisch.

## Downloads

| Plattform | Paket | Voraussetzungen | Verwendung & Prüfsummen |
| --- | --- | --- | --- |
| **macOS** | [Fernruf_0.9.1_aarch64.dmg](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_aarch64.dmg) | macOS 13+ · Apple Silicon (ARM64) | Image öffnen und Fernruf in den Programme-Ordner ziehen · [Versionshinweise](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) |
| **Windows** | [Installer (.exe)](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_x64-setup.exe) · [Portable ZIP](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_x64-portable.zip) · [Standalone (`Fernruf.exe`)](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf.exe) | Windows 10/11 · x64 | NSIS-Installer starten, ZIP entpacken oder `Fernruf.exe` ausführen · [Versionshinweise](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) |
| **Linux** | [AppImage](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_amd64.AppImage) · [DEB](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_amd64.deb) | Debian 13 / Ubuntu 26.04 Desktop · x86-64 | `chmod +x` + AppImage starten oder `sudo apt install ./Fernruf_0.9.1_amd64.deb` · [Versionshinweise](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) |

> [!NOTE]
> **Fernruf 0.9.1 Release** · macOS · Windows · Linux · [SHA256SUMS](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS).
> Fernruf nutzt das systemeigene OpenSSH. Die macOS-App ist ad-hoc signiert und nicht von Apple notarisiert; die Windows-Dateien sind unsigniert. **Linux-Testhinweis:** Das App-Lock-Verhalten beim Ruhezustand und Aufwachen muss auf physischer x86-64-Hardware noch abschließend verifiziert werden.

### Download überprüfen

Lade [SHA256SUMS](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) herunter und vergleiche den Eintrag deiner Datei mit der lokal berechneten SHA-256-Prüfsumme (im Download-Ordner ausführen und Dateinamen bei Bedarf anpassen):

- **macOS:** `shasum -a 256 Fernruf_0.9.1_aarch64.dmg`
- **Windows PowerShell:** `Get-FileHash -Algorithm SHA256 .\Fernruf_0.9.1_x64-setup.exe`
- **Linux:** `sha256sum Fernruf_0.9.1_amd64.AppImage`

## Screenshot

![Fernruf mit neun kompakten Serverkarten](https://raw.githubusercontent.com/dimadr/fernruf-site/main/assets/dashboard.webp)

*Englische Oberfläche · KI-generierte Abbildung mit Beispielservern*

## Inhaltsverzeichnis

- [Warum Fernruf?](#warum-fernruf)
- [Funktionen](#funktionen)
- [Aktuelle Release-Highlights](#aktuelle-release-highlights)
- [Sicherheit und Datenhoheit](#sicherheit-und-datenhoheit)
- [Architektur](#architektur)
- [Einordnung unter SSH-Tools](#einordnung-unter-ssh-tools)
- [Installation und Entwicklung](#installation-und-entwicklung)
- [Roadmap](#roadmap)
- [Support und Feedback](#support-und-feedback)
- [Lizenz und Projektstatus](#lizenz-und-projektstatus)

## Warum Fernruf?

- **Local-First.** Server direkt vom eigenen Rechner aus verwalten – ohne separates Management-Gateway.
- **Vorhandene SSH-Konfiguration.** Fernruf erstellt die Serverliste beim Start aus expliziten Aliasen in `~/.ssh/config` und den unterstützten `Include`-Dateien. Favoriten und Gruppen folgen diesen Aliasen. Neue SSH- oder SFTP-Verbindungen nutzen die aktuelle OpenSSH-Konfiguration, konfigurierte Identitäten und Host-Trust-Dateien.
- **Kein Account-Zwang, keine Hersteller-Cloud.** Die optionale Synchronisierung nutzt deinen eigenen SFTP-Speicher.
- **Keine Anwendungs-Telemetrie.** Es sind weder Analyse- noch Synchronisierungsdienste des Entwicklers in die Architektur integriert.
- **Grundsätzlich kostenlos.** Die Kernfunktionen kommen ohne Abonnements oder kostenpflichtige Feature-Gates aus.
- **Kleiner Desktop-Fußabdruck.** Rust und Tauri nutzen den systemeigenen WebView statt einer gebündelten Chromium-Laufzeitumgebung.

## Funktionen

| Komponente | Funktionsumfang |
| --- | --- |
| **Hosts** | Erkennung von Aliasen aus der OpenSSH-Konfiguration; Verbindungsstatus; Entsperren geschützter Schlüssel über den lokalen SSH-Agent |
| **Terminal** | Interaktive SSH-Sitzungen über ein echtes Pseudo-Terminal (PTY) und `xterm.js`; Port-Weiterleitungen aus der eigenen SSH-Config werden beachtet (bei Hintergrundabfragen und SFTP deaktiviert); das Schließen eines Tabs blockiert nie das Fenster und lässt andere Sitzungen weiterlaufen |
| **Workspaces** | Bis zu vier Terminalfenster pro Workspace, drei nebeneinander über dem aktiven; jeder Server aus der Seitenleiste lässt sich per Drag-and-Drop in den Arbeitsbereich ziehen; die Seitenleiste zeigt offene Sitzungen aller Workspaces, und per Drag-and-Drop lassen sie sich ohne Neuverbindung verschieben |
| **Lokales Terminal** | `+ Terminal` öffnet die Login-Shell des Benutzers ohne Server; lokale und SSH-Tabs teilen sich eine Tableiste und das App-Lock-Verhalten |
| **Dashboard** | Automatisches Monitoring unterstützter Remote-Systeme (CPU, RAM, Festplatten); die Auswahl eines Servers links öffnet ihn rechts – vor und nach dem Entsperren von App Lock |
| **Gruppen** | Verschachtelte Gruppen mit Erstellen, Umbenennen, Löschen und Drag-and-Drop; beim Löschen bleiben Server und SSH-Konfiguration erhalten; die Struktur wird zwischen Starts wiederhergestellt |
| **Favoriten & Suche** | Favoriten-Bereich in der Seitenleiste; Suche nach Alias, Adresse, Benutzer und Gruppe ohne Änderung der Quelldaten |
| **SSH-Tabs** | Bis zu 12 unabhängige Sitzungen; Tab-Wechsel und Navigation beenden keine Verbindung; jeder Tab behält seinen eigenen Scrollback-Puffer; Verbindungsstatus, Umbenennen, Schließbestätigung; SSH-Port-Weiterleitungen bleiben aktiv, belegte lokale Ports werden gemeldet |
| **Verlauf** | Lokale SQLite-Datenbank und historische Metrik-Diagramme |
| **SFTP** | Zwei-Fenster-Browser (lokal/remote); Sortierung, versteckte Dateien, Mehrfachauswahl, Drag-and-Drop, Datei- und Ordnerübertragungen, Fortschritt, Geschwindigkeit, Abbruch, Umbenennen, Erstellen und Löschen |
| **Sicherheit** | Bestätigungen vor Überschreiben und Löschen, gestufte Veröffentlichung übertragener Dateien sowie strikte SSH-Host-Key-Prüfung mit expliziter Fingerprint-Bestätigung für unbekannte Hosts und Ablehnung geänderter Schlüssel |
| **Fenster** | Startgröße passend für vier Serverkarten (2×2); benutzerdefinierte Fenstergröße wird gespeichert und skalierungsabhängig auf den nutzbaren Bildschirmbereich begrenzt |
| **Synchronisierung** | Optionale verschlüsselte SFTP-Synchronisierung von Host-Aliasen, Gruppen-Metadaten und ausgewählten Einstellungen; Konfliktlösung und explizite Löschprotokolle |
| **Backup** | Expliziter verschlüsselter `.fernbackup`-Export und -Import von Profilen, Einstellungen und Workspace-Layouts samt Vorschau sowie Wiederherstellung von SSH-Konfiguration und Schlüsseln aus älteren Archiven |
| **App Lock** | Optionaler sechsstelliger PIN auf allen Plattformen (plus Touch ID unter macOS); automatische Sperre beim Start, bei OS-Bildschirmsperre oder Ruhezustand/Aufwachen sowie nach 1–30 Minuten Inaktivität; manuelle Sperre über die Seitenleiste oder `Cmd+L` / `Ctrl+L`; steigende Wartezeiten nach Fehlversuchen; Sperrstatus wird im Backend durchgesetzt |
| **Erscheinungsbild** | Helles und dunkles Design; Oberfläche auf Russisch, Englisch, Deutsch und vereinfachtem Chinesisch; benutzerdefinierte Akzentfarbe mit lesbarem Textkontrast und Zurücksetzen auf Standard |
| **Neuer SSH-Host** | Dialog für einen neuen `~/.ssh/config`-Eintrag: Alias, Hostname, Benutzer, Port, SSH-Agent, vorhandener Schlüssel, neuer Ed25519-Schlüssel per `ssh-keygen` oder Passwort-Authentifizierung; Config-Vorschau, Backup vor dem Anhängen und Verbindungstest |
| **Arbeitsbereich** | Das Terminal füllt den gesamten Arbeitsbereich bei ausgeblendetem Monitoring; bei aktivem Monitoring regelt ein Trennbalken das Verhältnis (wird gespeichert); Maximieren, Wiederherstellen und Einklappen |

> Das Monitoring hängt von den auf dem Remote-Host verfügbaren Befehlen ab. SFTP hat dokumentierte Implementierungsgrenzen; symbolische Links werden nicht als reguläre Dateien kopiert.

## Aktuelle Release-Highlights

### [v0.9.1](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1)

In Fernruf 0.9.1 sind die Serverkarten unter macOS, Windows und Linux einheitlich 205 Pixel hoch. Wenn Messwerte eintreffen, bleiben die Schaltflächen und die Balken für CPU, RAM und Speicherplatz an derselben Stelle.

Auto steht neben der Serveradresse, Entsperren neben dem Status. Bewege den Mauszeiger über „Passwort erforderlich“, um die Erklärung zu lesen. Lange Namen und Meldungen lassen sich innerhalb der Karte scrollen.

### v0.9.0

- **Plattformübergreifender Gleichstand.** **macOS**, **Windows** und **Linux** tragen nun dieselbe Versionsnummer `0.9.0` mit identischem Kernfunktionsumfang auf allen drei Betriebssystemen.
- **Linux-Desktop-Pakete.** Offizielle `AppImage`- und `.deb`-Pakete für Debian 13 und Ubuntu 26.04 (x86-64) mit themenkonformen Steuerelementen, deutlich hervorgehobenen destruktiven Aktionen und lokalisierten SSH-Wiederherstellungswarnungen beim Start (SSH bleibt während ausstehender Wiederherstellung gesperrt).
- **Deutsche Oberfläche.** Deutsche Übersetzungen auf allen drei Plattformen angeglichen, inklusive plattformspezifischer Hinweise (macOS Keychain, Windows-Anmeldeinformationsverwaltung). Wähle **Deutsch** in den Einstellungen – Fernruf merkt sich die Auswahl auf diesem Gerät.

### v0.8.6 RC

- Sichereres SFTP-Umbenennen auf unterstützten OpenSSH-Servern, verbesserte Wiederherstellung abgebrochener Übertragungen, höhere Zuverlässigkeit bei Backup und Synchronisierung, App-Lock- und SSH-Prozessbereinigung sowie macOS-Packaging-Prüfungen.
- AST-01, AST-10 und R-02 haben die native Abnahme unter macOS 27.3 in einer isolierten Test-APP mit unverändertem Produktcode bestanden. Alle 16 Astra-Befunde sind laut abgeschlossener Abnahme behoben. Siehe [Changelog](CHANGELOG.md).

#### v0.8.5

- Wiederherstellung abgebrochener historischer SSH-Wiederherstellungen und SFTP-Uploads.
- Sichereres Schreiben der SSH-Konfiguration und Aufbewahrung der zehn neuesten von Fernruf erstellten Konfigurations-Backups.
- App-Lock-Wartezeiten bleiben über Neustarts hinweg bestehen.
- Korrekturen an Workspaces, Synchronisierung und Übersetzungen; aktualisierte Abhängigkeiten.
- Mindestens macOS 13.0; Apple-Silicon-Build verifiziert. Siehe [Changelog](CHANGELOG.md).

#### v0.8.3

- **Passwort-Authentifizierung.** Der Dialog „Neuer SSH-Host“ bietet eine vierte Option, die nur `password` und `keyboard-interactive` erlaubt; OpenSSH fragt das Passwort beim Verbinden direkt im SSH-Terminal ab. Fernruf speichert, protokolliert, synchronisiert oder übergibt Passwörter niemals in Argumenten oder Umgebungsvariablen.
- **Hintergrundoperationen und Passwörter.** Monitoring und SFTP laufen ohne Terminal und können kein Passwort eingeben; solche Server zeigen „Passwort erforderlich“ an und werden nicht abgefragt. Schlüssel- und SSH-Agent-Einträge funktionieren wie gewohnt.
- **SSH-Fehler.** Unterscheidet Zeitüberschreitung, abgelehnte Verbindung, Netzwerk nicht erreichbar, DNS-Fehler, Authentifizierungsfehler, unbekannten Serverschlüssel, geänderten Serverschlüssel und sonstige SSH-Fehler in einem schließbaren Dialog mit lokalisierter Erklärung und technischem Text.
- **App-Icon.** Fernruf besitzt ein eigenes Anwendungs-Icon.

#### v0.7.1

- **Terminal-Stabilität.** Das Schließen eines Tabs (auch mit ungelesener Ausgabe) blockiert das Fenster nicht mehr: Die Sitzung wird in einem Hintergrund-Thread beendet, ausstehende Ausgaben werden verworfen und Kindprozesse ohne Verzögerung gestoppt.
- **Lokales Terminal.** `+ Terminal` neben `+ SSH` öffnet die Login-Shell des aktuellen Benutzers; App Lock stoppt lokale und SSH-Terminalprozesse und behält das Workspace-Layout bei.
- **Arbeitsbereich.** Beim Skalieren werden `xterm.js` und PTY ohne Verbindungsabbruch angepasst.
- **Neuer SSH-Host.** Optionale Passphrase wird ausschließlich per PTY an `ssh-keygen` übergeben; bestehende Schlüssel, Aliase und per Symlink verlinkte Configs werden nie überschrieben.
- **Oberflächensprachen & Seitenleistenfarbe.** Sofortiger Sprachwechsel mit lokaler Speicherung; benutzerdefinierte Seitenleistenfarbe mit mindestens 4,5:1 Kontrast.
- **Vorbereitung auf 0.8.** Terminal-Panels und Arbeitsbereich wurden in eigene Komponenten ausgelagert.

## Sicherheit und Datenhoheit

Fernruf nutzt das systemeigene OpenSSH und dessen Vertrauensmodell. Verbindungsparameter bleiben über die OpenSSH-Konfiguration unter deiner Kontrolle; unbekannte Host-Keys werden niemals stillschweigend akzeptiert, und es sind keine Änderungen an der Remote-`sshd`-Konfiguration nötig.

- **Passwort-Authentifizierung:** Erfolgt ausschließlich über das systemeigene OpenSSH im Terminal. Kein Feld, Befehlsargument, keine Umgebungsvariable, Logzeile, Synchronisierungsnutzlast und kein Backup enthält jemals das Passwort. Monitoring und SFTP können sich bei solchen Einträgen nicht authentifizieren und melden dies explizit.
- **Verschlüsselte Synchronisierung:** Standardmäßig deaktiviert. Nutzt **Argon2id** zur Schlüsselableitung und **XChaCha20-Poly1305** zur authentifizierten Verschlüsselung auf deinem eigenen SFTP-Speicher. Der Server speichert einen verschlüsselten Einstellungscontainer und kann lediglich Metadaten wie Dateigröße und Änderungszeiten sehen.
- **Ausschlüsse von der Synchronisierung:** Private und öffentliche SSH-Schlüssel, Passwörter, Schlüssel-Passphrases, SSH-Konfiguration, `known_hosts`, Terminalinhalte und der Monitoring-Verlauf werden nicht automatisch synchronisiert.
- **Backups:** Verschlüsselte `.fernbackup`-Archive enthalten Profile, Einstellungen und Workspace-Layouts. Ältere Archive können SSH-Konfiguration und Schlüssel mit Vorschau, Überschreibbestätigung, gestuftem Schreiben, Wiederherstellungsjournal und Rollback wiederherstellen. Import und Export nutzen native Dateidialoge und merken sich das letzte Verzeichnis.
- **App Lock:** Optional und lokal im Anmeldeinformationsspeicher des Betriebssystems gesichert (macOS-Schlüsselbund, Windows-Anmeldeinformationsverwaltung bzw. Linux Secret Service). Dort liegen ein zufälliges Salt und ein Argon2id-Verifier (niemals die PIN selbst); Touch ID nutzt unter macOS `LocalAuthentication`. Das Rust-Backend verwaltet den Sperrstatus und weist sensible Befehle ab, löscht zwischengespeicherte Geheimnisse sowie Terminalinhalte und beendet Terminalprozesse samt Port-Weiterleitungen (laufende SFTP-Übertragungen bleiben bestehen). Bei vergessener PIN muss der Eintrag `com.dimadr.sshmanager.applock` im Anmeldeinformationsspeicher (z. B. Schlüsselbundverwaltung unter macOS) gelöscht werden.

> [!IMPORTANT]
> Lies vor dem Aktivieren der Synchronisierung das vollständige [Sicherheitsmodell](SECURITY.md) und die [Synchronisierungsspezifikation](SYNC.md). Halte unabhängige Backups vor. Lokale Datenbanken werden nicht durch die Sync-Passphrase verschlüsselt.

## Architektur

```text
Desktop UI — SvelteKit / TypeScript / xterm.js
             |
      Tauri IPC boundary
             |
          Rust core
     /       |        \
  OpenSSH   SQLite    encrypted sync container
     |                  |
SSH / SFTP          user-owned SFTP storage
```

| Schicht | Technologie / Verantwortung |
| --- | --- |
| **Laufzeit & Backend** | Tauri 2 und Rust — Desktop-Runtime, Prozess-Lebenszyklus und Backend-Schutzmechanismen |
| **Oberfläche & Terminal** | SvelteKit, Svelte 5, TypeScript, `xterm.js` und `portable-pty` |
| **UI & Lokalisierung** | `shadcn-svelte` Button/Dialog mit semantischen Farbtokens; einheitlicher Katalog (`src/lib/i18n/messages.ts`) in 4 Sprachen |
| **Transport & Vertrauen** | Systemeigenes OpenSSH — Verbindungen und Host-Key-Verifizierung |
| **Lokaler Speicher** | SQLite — lokale Einstellungen und Monitoring-Verlauf |
| **Kryptografie** | `RustCrypto` — authentifizierte Synchronisierungscontainer (`Argon2id` + `XChaCha20-Poly1305`) |

## Einordnung unter SSH-Tools

Öffentliche Positionierung auf Basis der verlinkten offiziellen Dokumentation (Stand: `2026-12-01`; kein Sicherheitsranking und kein Anspruch auf Funktionsüberlegenheit):

| Projekt | Hauptansatz | Besondere Stärken |
| --- | --- | --- |
| [**Fernruf**](https://dimadr.github.io/fernruf-site/de.html) | Lokale Desktop-Anwendung mit systemeigenem OpenSSH | Integriertes Monitoring/Verlauf und Zwei-Fenster-SFTP; optionale verschlüsselte Synchronisierung auf eigenem Speicher |
| [Termius](https://www.termius.com/pricing) | Plattformübergreifender SSH-Client mit lokalen und Abo-Funktionen | Host-Organisation, SSH/SFTP, geräteübergreifende Synchronisierung in entsprechenden Tarifen |
| [Tabby](https://tabby.sh/about/features) | Erweiterbares plattformübergreifendes Terminal | SSH, lokale Shells, serielle Verbindungen, Tabs, geteilte Ansichten und Plugins |
| [OmnySSH](https://github.com/timhartmann7/omnyssh) | Rust-basierter Server-Manager mit GUI und TUI | Live-Monitoring, SSH-Terminal, Zwei-Fenster-SFTP und Administrationstools |
| [Termix](https://github.com/Termix-SSH/Termix) | Selbst gehostete, pluginbasierte Server-Management-Plattform | SSH, Dateimanagement, Metriken, Remote-Desktop und weitere Plugins |

## Installation und Entwicklung

### Plattform-Hinweise

Alle drei Plattformen bieten denselben Kernfunktionsumfang von Fernruf und nutzen das systemeigene OpenSSH:

- **macOS:** Erfordert macOS 13+ auf Apple Silicon (ARM64). Öffne `Fernruf_0.9.1_aarch64.dmg` und ziehe Fernruf in den Programme-Ordner. Die App ist ad hoc signiert und von Apple nicht notarisiert. Gatekeeper kann beim ersten Start warnen.
- **Windows:** Erfordert Windows 10/11 x64. Nutze den NSIS-Installer (`Fernruf_0.9.1_x64-setup.exe`), entpacke das portable ZIP (`Fernruf_0.9.1_x64-portable.zip`) oder starte die eigenständige `Fernruf.exe` (dieselbe Datei wie im ZIP). Alle Windows-Dateien sind unsigniert; SmartScreen kann beim ersten Start warnen. Die Windows-Quellen liegen im Branch [`windows-foundation`](https://github.com/dimadr/Fernruf/tree/windows-foundation).
- **Linux:** Für Debian 13 / Ubuntu 26.04 Desktop (x86-64). Installiere `Fernruf_0.9.1_amd64.deb` mit `sudo apt install ./Fernruf_0.9.1_amd64.deb` oder starte das AppImage (`chmod +x Fernruf_0.9.1_amd64.AppImage && ./Fernruf_0.9.1_amd64.AppImage`). Das App-Lock-Verhalten bei Ruhezustand und Aufwachen muss auf physischer x86-64-Hardware noch überprüft werden. Die Linux-Quellen liegen im Branch [`linux-port`](https://github.com/dimadr/Fernruf/tree/linux-port).

> [!WARNING]
> **SFTP-Ersetzungslimit:** Die vorhandene Remote-Datei darf nicht größer als `32 MiB` sein, und ihr Name ist während der Veröffentlichung kurzzeitig nicht verfügbar. Abgebrochene Übertragungen lassen sich auf dem ursprünglichen Mac mithilfe des gespeicherten Wiederherstellungsjournals und des Keychain-Schlüssels wiederherstellen. Details stehen in [SECURITY.md](SECURITY.md).

### Aus dem Quellcode bauen

Voraussetzungen: Rust, Node.js/npm, OpenSSH sowie die [Tauri-Plattformvoraussetzungen](https://v2.tauri.app/start/prerequisites/). Unter macOS zusätzlich die Xcode Command Line Tools.

```sh
git clone https://github.com/dimadr/Fernruf.git
cd Fernruf
npm ci
npm run tauri dev
```

macOS-Disk-Image bauen und prüfen:

```sh
npm run tauri build -- --bundles app
npm run package:macos
```

Frontend- und Backend-Prüfungen ausführen:

```sh
npm run check
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
node --test tests/*.test.mjs
```

> Die Bundle-ID `com.dimadr.sshmanager` und der Cargo-Crate-Name bleiben aus Kompatibilitätsgründen für bestehende lokale Daten und Build-Konfigurationen erhalten.

## Roadmap

| Version | Meilenstein | Status |
| --- | --- | --- |
| `0.6.1` | Zuverlässigkeit und Sicherheitskorrekturen bei der Synchronisierung | Abgeschlossen |
| `0.6.2` | Verschlüsselter Offline-Export/-Import; optionale SSH-Schlüssel; Passphrase ab 20 Zeichen; Umbenennung in Fernruf | Abgeschlossen |
| `0.6.3` | App Lock (6-stellige PIN, Touch ID); auto/manuelle Sperre; Backend-Guards; Cache-Löschung | Abgeschlossen |
| `0.7.0` | Verschachtelte Host-Gruppen mit Drag-and-Drop, Favoriten & Suche, unabhängige SSH-Tabs | Abgeschlossen |
| `0.7.1` | Terminal-Stabilität, lokale Terminal-Tabs, anpassbarer Arbeitsbereich, „Neuer SSH-Host“-Dialog, i18n, Seitenleistenfarbe | Abgeschlossen |
| `0.7.2` | Gemeinsame Button-/Dialog-Komponenten, app-weite Farbe, Seitenleisten-Fixes, Tab-Fingerprint-Bestätigung | Abgeschlossen |
| `0.8.0` | Workspaces mit bis zu vier Terminalfenstern; Sitzungen per Drag-and-Drop verschieben | Abgeschlossen |
| `0.8.2` | Sicherheits-Härtung für App Lock, SSH-Host-Key-Bestätigung, Synchronisierung und Backups | Abgeschlossen |
| `0.8.3` | Passwort-Auth über systemeigenes OpenSSH, SSH-Fehlerklassifizierung und -Dialog, App-Icon | Abgeschlossen |
| `0.8.4` | Aktuelle SSH-Profilauflösung, FR-013-Fix, sichereres SFTP-Überschreiben | Abgeschlossen |
| `0.8.5 RC` | Transaktionale SSH-Dateiwiederherstellung, SFTP-Recovery, FSAL-1.0, erstes öffentliches macOS-ARM64-Release | Veröffentlicht |
| **`0.8.6 RC`** | SFTP-Umbenennungssicherheit, Backup-/Sync-Zuverlässigkeit, App-Lock- & SSH-Lebenszyklus-Fixes (macOS ARM64, Windows x64) | Veröffentlicht |
| **`0.9.0`** | **macOS · Windows · Linux · Deutsch** (einheitlicher Funktionsumfang & Release-Stand) | **Veröffentlicht** |
| **`0.9.1`** | Kompakte Serverkarten · macOS · Windows · Linux | **Veröffentlicht** |
| `1.0` | Unabhängiges Sicherheitsaudit, Stabilisierung und erstes stabiles Cross-Platform-Release | Geplant |

## Support und Feedback

Fernruf wird kostenlos und **AS IS** („wie besehen“) bereitgestellt. Individueller technischer Support wird nicht angeboten. Reproduzierbare Fehler und konkrete Feature-Wünsche bitte über [GitHub Issues](https://github.com/dimadr/Fernruf/issues/new/choose) melden. Vor dem Melden von Sicherheitslücken [SECURITY.md](SECURITY.md) lesen und niemals Zugangsdaten oder private Konfigurationen veröffentlichen.

## Lizenz und Projektstatus

Fernruf ist kostenlose, quelloffen einsehbare Software (Source Available) unter der [Fernruf Source Available License 1.0 (FSAL-1.0)](LICENSE) ([russische Übersetzung](LICENSE.ru.md)). Private und kommerzielle Nutzung, interne Anpassungen sowie die kostenlose Weitergabe unveränderter Kopien sind gestattet. Verkauf, Weitergabe modifizierter Versionen und Wiederverwendung von Fernruf-Code in anderen Produkten bedürfen der vorherigen schriftlichen Genehmigung des Urhebers.

Fernruf befindet sich im Pre-Release-Stadium. Bitte halte unabhängige Backups vor und prüfe die Eignung vor dem Einsatz in kritischer Infrastruktur.

- **Drittanbieter-Lizenzen:** [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md)
- **Website:** [dimadr.github.io/fernruf-site/](https://dimadr.github.io/fernruf-site/de.html)
- **Maintainer:** [dimadr](https://github.com/dimadr)