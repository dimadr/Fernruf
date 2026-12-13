import assert from 'node:assert/strict';
import {test} from 'node:test';
import {ordered, join, parent, bytes} from '../src/lib/sftp.ts';

test('panel sorting preserves selection names and keeps directories first', () => {
  const entry=(name,kind,size)=>({name,kind,size,mode:0o640,modified:123});
  const entries=[entry('файл 10','file',1),entry('.скрытый','file',2),entry('каталог','directory',5),entry('файл 2','file',3)];
  assert.deepEqual(ordered(entries,false,'name',false).map(e=>e.name),['каталог','файл 2','файл 10']);
  assert.deepEqual(ordered(entries,true,'size',true).map(e=>e.size),[5,3,2,1]);
  assert.equal(entries[0].name,'файл 10');
});
test('navigation preserves literal filenames and root, sizes distinguish empty files', () => {
  const name='  "Ю" $;[*]\\\n';
  assert.equal(join('/',name),'/'+name);
  assert.equal(parent(join('/folder',name)),'/folder');
  assert.equal(parent('/folder'),'/');
  assert.equal(parent('/'),'/');
  assert.equal(bytes(null),'—');
  assert.equal(bytes(0),'0 Б');
  assert.equal(bytes(1024),'1 КиБ');
});
test('navigation keeps Windows drive and UNC roots intact', () => {
  assert.equal(join('C:\\Users','файл.txt'),'C:\\Users\\файл.txt');
  assert.equal(parent('C:\\Users\\файл.txt'),'C:\\Users');
  assert.equal(parent('C:\\Users'),'C:\\');
  assert.equal(parent('C:\\'),'C:\\');
  assert.equal(join('C:\\','файл.txt'),'C:\\файл.txt');
  assert.equal(parent('C:/Users'),'C:/');
  assert.equal(join('C:/Users','файл.txt'),'C:/Users/файл.txt');
  assert.equal(parent('\\\\srv\\share\\dir'),'\\\\srv\\share');
  assert.equal(parent('\\\\srv\\share'),'\\\\srv\\share');
  assert.equal(join('\\\\srv\\share','file'),'\\\\srv\\share\\file');
});
