import assert from 'node:assert/strict';
import { test } from 'node:test';
import { joinDirectory, parentDirectory } from '../src/lib/backup-path.ts';

test('native dialog paths keep spaces, Unicode and external-volume components', () => {
  const file = '/Volumes/Внешний диск/Резервные копии/архив 2026.fernbackup';
  assert.equal(parentDirectory(file), '/Volumes/Внешний диск/Резервные копии');
  assert.equal(
    joinDirectory('/Volumes/Внешний диск/Резервные копии', 'новый архив.fernbackup'),
    '/Volumes/Внешний диск/Резервные копии/новый архив.fernbackup'
  );
});

test('long paths, root files and trailing separators are handled lexically', () => {
  const component = 'каталог с пробелами';
  const deep = `/${Array.from({ length: 40 }, () => component).join('/')}/файл.fernbackup`;
  assert.equal(parentDirectory(deep), deep.slice(0, deep.lastIndexOf('/')));
  assert.equal(parentDirectory('/архив.fernbackup'), '/');
  assert.equal(parentDirectory('C:\\Users\\Тест\\архив.fernbackup'), 'C:\\Users\\Тест');
  assert.equal(parentDirectory('/folder/'), '/');
  assert.equal(joinDirectory('/folder/', 'файл.fernbackup'), '/folder/файл.fernbackup');
  assert.equal(parentDirectory('файл.fernbackup'), undefined);
});
