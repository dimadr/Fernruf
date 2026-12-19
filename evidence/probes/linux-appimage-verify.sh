set -euo pipefail
export LC_ALL=C
cd "$1"
test -x AppRun && test -s Fernruf.desktop && test -s .DirIcon
sh -n AppRun
for f in usr/bin/ssh-manager usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/WebKit*Process usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/injected-bundle/*.so usr/lib/gio/modules/*.so; do
  ldd -r "$f" > ../link.log 2>&1 || { tail ../link.log; exit 1; }
  if grep -E 'not found|undefined symbol|version .* required' ../link.log; then echo "$f";exit 1;fi
  if [ "$f" = usr/bin/ssh-manager ]; then
    grep -E 'lib(webkit2gtk-4.1|glib-2.0|gtk-3|javascriptcoregtk-4.1|soup-3.0)\.so' ../link.log|cut -c1-105
    grep -q 'usr/bin/../lib/libwebkit2gtk' ../link.log
  fi
done
readelf -n usr/bin/ssh-manager |grep 'Build ID:'
echo 'ldd -r OK'
