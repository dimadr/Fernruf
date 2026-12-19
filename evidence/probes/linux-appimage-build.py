#!/usr/bin/env python3
"""Reproducible Debian 13 AppImage packaging for Fernruf 0.9.0.

Usage (on Debian 13 trixie root):
  linux-appimage-build.py fetch --work /root/Fernruf/build-0.9.0-repro
  cp /path/to/base.AppImage /root/Fernruf/build-0.9.0-repro/base.AppImage
  linux-appimage-build.py pack  --work /root/Fernruf/build-0.9.0-repro

Inputs are pinned in linux-appimage-0.9.0-inputs.json (snapshot repositories,
APT configuration, package versions and SHA-256) and
linux-appimage-0.9.0-base.json (base Tauri AppImage, runtime and application
binary SHA-256). The script refuses to extract anything when an input is
missing, extra, changed or does not match the pinned manifest.
"""
import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
DEFAULT_MANIFEST = HERE / 'linux-appimage-0.9.0-inputs.json'
DEFAULT_BASE_LOCK = HERE / 'linux-appimage-0.9.0-base.json'
DEFAULT_WORK = Path('/root/Fernruf/build-0.9.0-repro')
CANONICAL_WORK = '/root/Fernruf/build-0.9.0-repro'
APT_TEMPLATE = HERE / 'linux-appimage-apt.conf'
SOURCES_LIST = HERE / 'linux-appimage-sources.list'
SIGNED_BY = '[signed-by=/usr/share/keyrings/debian-archive-keyring.gpg]'
EXTERNAL = re.compile(
    r'^(?:ld-linux-x86-64|lib(?:c|dl|m|mvec|nsl|anl|pthread|resolv|rt|util|'
    r'gcc_s|stdc\+\+|systemd|udev|drm|gbm|GL|GLX|GLdispatch|EGL|GLESv2|vulkan|'
    r'X11|xcb|wayland-client))\.so\.'
)
WEBKIT_NAMES = [
    'WebKitWebProcess',
    'WebKitNetworkProcess',
    'WebKitGPUProcess',
    'injected-bundle/libwebkit2gtkinjectedbundle.so',
]
SQUASHFS_OPTIONS = [
    '-comp', 'zstd',
    '-Xcompression-level', '15',
    '-b', '1048576',
    '-processors', '1',
    '-noappend',
    '-all-root',
    '-no-xattrs',
    '-all-time', '0',
    '-mkfs-time', '0',
    '-root-time', '0',
    '-root-mode', '0755',
    '-reproducible',
]


def die(message):
    print(f'ERROR: {message}', file=sys.stderr)
    raise SystemExit(1)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def load_json(path):
    try:
        with open(path, encoding='utf-8') as handle:
            return json.load(handle)
    except FileNotFoundError:
        die(f'missing input file: {path}')
    except json.JSONDecodeError as error:
        die(f'invalid JSON in {path}: {error}')


def run(command, *, cwd=None, env=None, log=None, check=True):
    result = subprocess.run(
        [str(part) for part in command],
        cwd=str(cwd) if cwd else None,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if log:
        Path(log).write_text(result.stdout, encoding='utf-8')
    if check and result.returncode != 0:
        print(result.stdout, file=sys.stderr)
        die(f'command failed ({result.returncode}): {" ".join(str(part) for part in command)}')
    return result


def clean_env(work):
    env = os.environ.copy()
    env.update({
        'LC_ALL': 'C',
        'LANG': 'C',
        'TZ': 'UTC',
        'PYTHONDONTWRITEBYTECODE': '1',
    })
    lib = work / 'debian' / 'usr' / 'lib' / 'x86_64-linux-gnu'
    env['LD_LIBRARY_PATH'] = str(lib)
    return env


def verify_manifest(manifest, manifest_path):
    if manifest.get('format') != 1:
        die(f'unsupported manifest format in {manifest_path}')
    if manifest.get('version') != '0.9.0':
        die('manifest version must be 0.9.0')
    if manifest.get('apt_config_template') != APT_TEMPLATE.name:
        die('manifest names an unexpected APT configuration template')
    if manifest.get('sources_list') != SOURCES_LIST.name:
        die('manifest names an unexpected APT sources list')
    if sha256_file(APT_TEMPLATE) != manifest.get('apt_config_template_sha256'):
        die('APT configuration template was modified')
    if sha256_file(SOURCES_LIST) != manifest.get('sources_list_sha256'):
        die('APT sources list was modified')
    template = APT_TEMPLATE.read_text(encoding='utf-8')
    for required in [
        f'Dir::Etc "{CANONICAL_WORK}/apt";',
        f'Dir::State "{CANONICAL_WORK}/apt";',
        f'Dir::Cache "{CANONICAL_WORK}/apt";',
        'Acquire::AllowInsecureRepositories "false";',
        'Acquire::AllowDowngradeToInsecureRepositories "false";',
        'APT::Get::AllowUnauthenticated "false";',
        'Acquire::Check-Valid-Until "false";',
    ]:
        if required not in template:
            die(f'APT configuration is missing required setting: {required}')
    if 'trusted=yes' in template:
        die('APT configuration must not trust a repository without signature')
    sources = SOURCES_LIST.read_text(encoding='utf-8')
    if 'trusted=yes' in sources or 'deb.debian.org' in sources or 'security.debian.org' in sources:
        die('APT sources must use pinned snapshot.debian.org repositories without trusted=yes')
    expected_lines = []
    snapshots = manifest.get('snapshots') or {}
    for name in ('debian', 'debian-security'):
        repo = snapshots.get(name) or {}
        url = repo.get('url', '')
        suite = repo.get('suite', '')
        if not url.startswith('https://snapshot.debian.org/archive/') or not suite:
            die(f'snapshot {name} is not pinned to snapshot.debian.org')
        if not re.search(r'/20[0-9]{6}T[0-9]{6}Z$', url):
            die(f'snapshot {name} lacks a pinned timestamp: {url}')
        for field in ('inrelease_sha256', 'packages_sha256'):
            if not re.fullmatch(r'[0-9a-f]{64}', repo.get(field, '')):
                die(f'snapshot {name} has invalid {field}')
        expected_lines.append(f'deb {SIGNED_BY} {url} {suite} main')
    if sources.strip().splitlines() != expected_lines:
        die('APT sources list does not match the pinned snapshots in the manifest')
    packages = manifest.get('packages') or []
    if not packages:
        die('manifest has no pinned packages')
    filenames = set()
    for item in packages:
        for field in ('package', 'version', 'architecture', 'filename', 'sha256'):
            if not item.get(field):
                die(f'package entry lacks {field}: {item}')
        if not re.fullmatch(r'[0-9a-f]{64}', item['sha256']):
            die(f'invalid package SHA-256: {item["filename"]}')
        expected_name = (
            f"{item['package']}_{item['version'].replace(':', '%3a')}_{item['architecture']}.deb"
        )
        if item['filename'] != expected_name:
            die(f'package filename/version mismatch: {item["filename"]} != {expected_name}')
        if item['filename'] in filenames:
            die(f'duplicate package in manifest: {item["filename"]}')
        filenames.add(item['filename'])
    runtime_size = manifest.get('runtime_size')
    if not isinstance(runtime_size, int) or runtime_size <= 0:
        die('manifest runtime_size is invalid')


def verify_base(work, manifest, base_lock):
    if base_lock.get('format') != 1 or base_lock.get('version') != '0.9.0':
        die('base lock has an unsupported format or version')
    if base_lock.get('runtime_size') != manifest.get('runtime_size'):
        die('base lock runtime_size does not match manifest')
    for field in ('base_appimage_sha256', 'runtime_sha256', 'app_binary_sha256'):
        if not re.fullmatch(r'[0-9a-f]{64}', base_lock.get(field, '')):
            die(f'base lock has invalid {field}')
    base_path = work / 'base.AppImage'
    if not base_path.is_file() or base_path.is_symlink():
        die(f'missing pinned base AppImage: {base_path}')
    size = base_path.stat().st_size
    if size != base_lock.get('base_appimage_size'):
        die(f'base AppImage size mismatch: {size} != {base_lock.get("base_appimage_size")}')
    observed = sha256_file(base_path)
    if observed != base_lock['base_appimage_sha256']:
        die(f'base AppImage SHA-256 mismatch: {observed} != {base_lock["base_appimage_sha256"]}')
    runtime_size = manifest['runtime_size']
    digest = hashlib.sha256()
    with open(base_path, 'rb') as handle:
        remaining = runtime_size
        while remaining:
            chunk = handle.read(min(1024 * 1024, remaining))
            if not chunk:
                die('base AppImage is shorter than the pinned runtime')
            digest.update(chunk)
            remaining -= len(chunk)
        magic = handle.read(4)
    if digest.hexdigest() != base_lock['runtime_sha256']:
        die('runtime bytes of base AppImage do not match the pinned runtime SHA-256')
    if magic != b'hsqs':
        die(f'SquashFS does not start at pinned runtime offset {runtime_size}')


def verify_repository_metadata(work, manifest):
    lists = work / 'apt' / 'lists'
    if not lists.is_dir():
        die(f'missing APT lists directory: {lists}')
    files = sorted(path for path in lists.iterdir() if path.is_file())
    for name, repo in manifest['snapshots'].items():
        suite = repo['suite']
        inrelease = [p for p in files if p.name.endswith(f'_dists_{suite}_InRelease')]
        if len(inrelease) != 1:
            die(f'expected one signed InRelease for {suite}, found {len(inrelease)}')
        if sha256_file(inrelease[0]) != repo['inrelease_sha256']:
            die(f'InRelease metadata changed for {suite}: {inrelease[0].name}')
        packages = [p for p in files if p.name.endswith(f'_dists_{suite}_main_binary-amd64_Packages')]
        if len(packages) != 1:
            die(f'expected one Packages index for {suite}, found {len(packages)}')
        if sha256_file(packages[0]) != repo['packages_sha256']:
            die(f'Packages metadata changed for {suite}: {packages[0].name}')


def verify_apt_configuration(work, manifest):
    apt_conf = work / 'apt.conf'
    sources = work / 'apt' / 'sources.list'
    if not apt_conf.is_file() or not sources.is_file():
        die('APT configuration is missing; run fetch first')
    expected_conf = APT_TEMPLATE.read_text(encoding='utf-8').replace(CANONICAL_WORK, str(work))
    if apt_conf.read_text(encoding='utf-8') != expected_conf:
        die('APT configuration in work directory differs from the pinned template')
    expected_sources = SOURCES_LIST.read_text(encoding='utf-8')
    if sources.read_text(encoding='utf-8') != expected_sources:
        die('APT sources list in work directory differs from the pinned file')
    verify_repository_metadata(work, manifest)


def verify_packages(work, manifest):
    archives = work / 'apt' / 'archives'
    if not archives.is_dir():
        die(f'missing package archive directory: {archives}')
    expected = {item['filename']: item['sha256'] for item in manifest['packages']}
    actual = {}
    for entry in sorted(archives.iterdir(), key=lambda path: path.name):
        if entry.name == 'partial':
            continue
        if entry.name.endswith('.deb'):
            if entry.is_symlink() or not entry.is_file():
                die(f'package entry is not a regular file: {entry.name}')
            actual[entry.name] = entry
        elif entry.is_file():
            die(f'unexpected file in package archive directory: {entry.name}')
    missing = sorted(set(expected) - set(actual))
    if missing:
        die(f'missing package(s): {", ".join(missing)}')
    extra = sorted(set(actual) - set(expected))
    if extra:
        die(f'unexpected package(s): {", ".join(extra)}')
    if len(actual) != len(expected):
        die(f'package count mismatch: {len(actual)} != {len(expected)}')
    mismatched = []
    for name in sorted(expected):
        digest = sha256_file(actual[name])
        if digest != expected[name]:
            mismatched.append(f'{name} ({digest} != {expected[name]})')
    if mismatched:
        die(f'modified package(s): {"; ".join(mismatched)}')


def verify_all_inputs(work, manifest, base_lock, manifest_path):
    verify_manifest(manifest, manifest_path)
    verify_base(work, manifest, base_lock)
    verify_apt_configuration(work, manifest)
    verify_packages(work, manifest)


def cmd_fetch(work, manifest, manifest_path):
    verify_manifest(manifest, manifest_path)
    work.mkdir(parents=True, exist_ok=True)
    apt = work / 'apt'
    if apt.exists():
        shutil.rmtree(apt)
    for subdir in ('empty', 'log', 'archives/partial', 'lists/partial'):
        (apt / subdir).mkdir(parents=True, exist_ok=True)
    apt_conf = work / 'apt.conf'
    apt_conf.write_text(
        APT_TEMPLATE.read_text(encoding='utf-8').replace(CANONICAL_WORK, str(work)),
        encoding='utf-8',
    )
    shutil.copyfile(SOURCES_LIST, apt / 'sources.list')
    run(['apt-get', '-c', apt_conf, 'update'], log=work / 'fetch-update.log')
    update_log = (work / 'fetch-update.log').read_text(encoding='utf-8')
    for line in update_log.splitlines():
        if line.startswith(('W:', 'E:', 'Err:')):
            die(f'APT update reported an error or warning: {line}')
    if 'InRelease' not in update_log:
        die('APT update did not fetch signed InRelease metadata')
    verify_repository_metadata(work, manifest)
    archives = apt / 'archives'
    pins = [
        f"{item['package']}={item['version']}"
        for item in sorted(manifest['packages'], key=lambda entry: entry['filename'])
    ]
    run(
        ['apt-get', '-c', apt_conf, 'download', *pins],
        cwd=archives,
        log=work / 'fetch-download.log',
    )
    verify_packages(work, manifest)
    lines = []
    for item in sorted(manifest['packages'], key=lambda entry: entry['filename']):
        lines.append(f"{item['sha256']}  apt/archives/{item['filename']}")
    (work / 'packages.sha256').write_text('\n'.join(lines) + '\n', encoding='utf-8')
    print(f"Fetched and verified {len(manifest['packages'])} pinned Debian packages")


def copy_file(src, dst, mode):
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(src, dst)
    os.chmod(dst, mode)


def normalize_tree(app):
    for root, dirs, files in os.walk(app):
        dirs.sort()
        files.sort()
        os.chmod(root, 0o755)
        for name in files:
            path = Path(root) / name
            if path.is_symlink():
                continue
            mode = path.stat().st_mode
            os.chmod(path, 0o755 if mode & 0o111 else 0o644)


def build_appdir(work, manifest, base_lock):
    app = work / 'AppDir'
    if app.exists():
        shutil.rmtree(app)
    root = work / 'debian' / 'usr'
    base = work / 'base-extract'
    lib = root / 'lib' / 'x86_64-linux-gnu'
    d = app / 'usr' / 'lib'
    share = app / 'usr' / 'share'
    for directory in (app / 'usr' / 'bin', share / 'applications', share / 'icons', d):
        directory.mkdir(parents=True, exist_ok=True)
    binary = base / 'usr' / 'bin' / 'ssh-manager'
    if sha256_file(binary) != base_lock['app_binary_sha256']:
        die('base AppImage ssh-manager SHA-256 does not match the base lock')
    copy_file(binary, app / 'usr' / 'bin' / 'ssh-manager', 0o755)
    desktop_src = base / 'usr' / 'share' / 'applications' / 'Fernruf.desktop'
    desktop_text = desktop_src.read_text(encoding='utf-8')
    desktop_text = re.sub(r'(?m)^Categories=.*$', 'Categories=Network;RemoteAccess;', desktop_text)
    desktop_dst = share / 'applications' / 'Fernruf.desktop'
    desktop_dst.parent.mkdir(parents=True, exist_ok=True)
    desktop_dst.write_text(desktop_text, encoding='utf-8')
    os.chmod(desktop_dst, 0o644)
    icons_src = base / 'usr' / 'share' / 'icons'
    for src in sorted(icons_src.rglob('*')):
        if src.is_file():
            rel = src.relative_to(icons_src)
            copy_file(src, share / 'icons' / rel, 0o644)
    copy_file(base / 'Fernruf.png', app / 'Fernruf.png', 0o644)
    for link, target in (
        ('Fernruf.desktop', 'usr/share/applications/Fernruf.desktop'),
        ('ssh-manager.png', 'usr/share/icons/hicolor/128x128/apps/ssh-manager.png'),
        ('.DirIcon', 'ssh-manager.png'),
    ):
        link_path = app / link
        if link_path.is_symlink() or link_path.exists():
            link_path.unlink()
        os.symlink(target, link_path)
    wk = 'x86_64-linux-gnu/webkit2gtk-4.1'
    for name in WEBKIT_NAMES:
        src = lib / 'webkit2gtk-4.1' / name
        if not src.is_file():
            die(f'missing WebKit runtime file: {src}')
        mode = 0o755 if src.stat().st_mode & 0o111 else 0o644
        copy_file(src, d / wk / name, mode)
    gio_src = lib / 'gio' / 'modules'
    if not gio_src.is_dir():
        die(f'missing GIO modules directory: {gio_src}')
    for src in sorted(gio_src.glob('*.so')):
        copy_file(src, d / 'gio' / 'modules' / src.name, 0o755 if src.stat().st_mode & 0o111 else 0o644)
    schemas_src = root / 'share' / 'glib-2.0' / 'schemas'
    for src in sorted(schemas_src.rglob('*')):
        if src.is_file():
            copy_file(src, share / 'glib-2.0' / 'schemas' / src.relative_to(schemas_src),
                      0o755 if src.stat().st_mode & 0o111 else 0o644)
    env = clean_env(work)
    run(
        [root / 'bin' / 'glib-compile-schemas', '--strict', share / 'glib-2.0' / 'schemas'],
        env=env,
        log=work / 'schemas.log',
    )
    q = [app / 'usr' / 'bin' / 'ssh-manager', *sorted(path for path in d.rglob('*') if path.is_file())]
    system = set()
    index = 0
    while index < len(q):
        source_file = q[index]
        output = run(['readelf', '-d', source_file], env=env).stdout
        for name in re.findall(r'NEEDED.*?\[(.*?)\]', output):
            if EXTERNAL.match(name):
                system.add(name)
                continue
            if (d / name).exists():
                continue
            src = lib / name
            if not src.is_file():
                candidates = sorted(lib.rglob(name))
                src = candidates[0] if candidates else src
            if not src.is_file():
                die(f'missing library for ELF closure: {name} (needed by {source_file})')
            mode = 0o755 if src.stat().st_mode & 0o111 else 0o644
            copy_file(src, d / name, mode)
            q.append(d / name)
        index += 1
    (work / 'external.txt').write_text('\n'.join(sorted(system)) + '\n', encoding='utf-8')
    webkit = d / 'libwebkit2gtk-4.1.so.0'
    old = ('/usr/lib/' + wk).encode()
    new = ('././/lib/' + wk).encode()
    assert len(old) == len(new)
    blob = webkit.read_bytes()
    if old not in blob:
        die('WebKit helper path marker was not found in libwebkit2gtk-4.1.so.0')
    webkit.write_bytes(blob.replace(old, new))
    del blob
    for source_file in sorted(q[1:], key=lambda path: str(path.relative_to(app))):
        rel = os.path.relpath(d, source_file.parent)
        run(
            [root / 'bin' / 'patchelf', '--set-rpath', '$ORIGIN' + ('/' + rel if rel != '.' else ''),
             source_file],
            env=env,
            log=None,
        )
    run([root / 'bin' / 'gio-querymodules', d / 'gio' / 'modules'], env=env, log=work / 'gio.log')
    docs = root / 'share' / 'doc'
    for doc in sorted(docs.glob('*/copyright')):
        if doc.is_file():
            copy_file(doc, share / 'doc' / doc.parent.name / 'copyright', 0o644)
    launcher = app / 'AppRun'
    launcher.write_text(
        '#!/bin/sh\n'
        'set -eu\n'
        'APPDIR=$(dirname "$(readlink -f "$0")")\n'
        'export APPDIR\n'
        'cd "$APPDIR/usr"\n'
        'export XDG_DATA_DIRS="$APPDIR/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"\n'
        'export GSETTINGS_SCHEMA_DIR="$APPDIR/usr/share/glib-2.0/schemas"\n'
        'export GIO_MODULE_DIR="$APPDIR/usr/lib/gio/modules"\n'
        'export WEBKIT_INJECTED_BUNDLE_PATH="$APPDIR/usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/injected-bundle"\n'
        'exec "$APPDIR/usr/bin/ssh-manager" "$@"\n',
        encoding='utf-8',
    )
    os.chmod(launcher, 0o755)
    normalize_tree(app)
    return app, len(q)


def cmd_pack(work, manifest, base_lock, manifest_path, output=None):
    verify_all_inputs(work, manifest, base_lock, manifest_path)
    runtime_size = manifest['runtime_size']
    for name in ('debian', 'base-extract', 'AppDir', 'runtime', 'current.sqfs'):
        target = work / name
        if target.is_dir():
            shutil.rmtree(target)
        elif target.exists():
            target.unlink()
    base_bytes = (work / 'base.AppImage').read_bytes()[:runtime_size]
    (work / 'runtime').write_bytes(base_bytes)
    if hashlib.sha256(base_bytes).hexdigest() != base_lock['runtime_sha256']:
        die('extracted runtime SHA-256 mismatch')
    debian = work / 'debian'
    debian.mkdir()
    for item in sorted(manifest['packages'], key=lambda entry: entry['filename']):
        run(['dpkg-deb', '-x', work / 'apt' / 'archives' / item['filename'], debian])
    env = clean_env(work)
    run(
        [debian / 'usr' / 'bin' / 'unsquashfs', '-o', str(runtime_size),
         '-d', str(work / 'base-extract'), str(work / 'base.AppImage')],
        cwd=work,
        env=env,
        log=work / 'base-extract.log',
    )
    app, closure = build_appdir(work, manifest, base_lock)
    run(
        [debian / 'usr' / 'bin' / 'mksquashfs', app, work / 'current.sqfs', *SQUASHFS_OPTIONS],
        env=env,
        log=work / 'squash.log',
    )
    out = Path(output) if output else (work / 'Fernruf_0.9.0_amd64.AppImage')
    with open(out, 'wb') as destination:
        destination.write((work / 'runtime').read_bytes())
        with open(work / 'current.sqfs', 'rb') as source:
            shutil.copyfileobj(source, destination)
    os.chmod(out, 0o755)
    print(json.dumps({
        'output': str(out),
        'size': out.stat().st_size,
        'sha256': sha256_file(out),
        'elf_closure': closure,
        'runtime_sha256': sha256_file(work / 'runtime'),
        'squashfs_sha256': sha256_file(work / 'current.sqfs'),
    }, indent=2))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('command', choices=['fetch', 'pack', 'build'])
    parser.add_argument('--work', default=str(DEFAULT_WORK))
    parser.add_argument('--manifest', default=str(DEFAULT_MANIFEST))
    parser.add_argument('--base-lock', default=str(DEFAULT_BASE_LOCK))
    parser.add_argument('--output')
    args = parser.parse_args()
    work = Path(args.work)
    manifest = load_json(args.manifest)
    if args.command == 'fetch':
        cmd_fetch(work, manifest, args.manifest)
    elif args.command == 'pack':
        base_lock = load_json(args.base_lock)
        cmd_pack(work, manifest, base_lock, args.manifest, args.output)
    else:
        cmd_fetch(work, manifest, args.manifest)
        base_lock = load_json(args.base_lock)
        cmd_pack(work, manifest, base_lock, args.manifest, args.output)


if __name__ == '__main__':
    main()
