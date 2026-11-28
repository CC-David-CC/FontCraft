import init, {inspect_font} from './engine.js';

const byId = id => document.getElementById(id);
const title = byId('title'), fonts = byId('fonts'), sample = byId('sample');
const pageSize = 48, limit = 24 * 1024 * 1024;
let collection = [], page = 0, revision = 0, saved = 0, identity = 0;
async function readFace(name, bytes) {
  if (!bytes.length || bytes.length > limit) throw Error('Choose a font smaller than 24 MiB.');
  const [meta, glyphs] = JSON.parse(inspect_font(name, bytes));
  const face = new FontFace('FontCraft-' + crypto.randomUUID(), bytes);
  await face.load();
  return {name, bytes, meta, glyphs, face};
}
function current() { return collection[fonts.selectedIndex]; }
function render() {
  const entry = current();
  const glyphs = entry?.glyphs ?? [];
  sample.style.fontFamily = entry?.face.family ?? 'inherit';
  byId('details').textContent = entry ? [entry.meta.family,entry.meta.style,entry.meta.format,
    entry.meta.glyph_count + ' glyphs'].join(' · ') : 'Import a TrueType or OpenType font from My files.';
  const buttons = glyphs.slice(page * pageSize, (page + 1) * pageSize).map(({ch,name}) => {
    const node = document.createElement('button');
    node.textContent = ch;
    node.title = 'U+' + ch.codePointAt(0).toString(16).toUpperCase() + (name ? ' ' + name : '');
    node.style.fontFamily = entry.face.family;
    node.onclick = () => { sample.setRangeText(ch, sample.selectionStart, sample.selectionEnd, 'end'); revision++; };
    return node;
  });
  byId('glyphs').replaceChildren(...buttons);
  byId('page').value = glyphs.length ? (page + 1) + ' / ' + Math.ceil(glyphs.length / pageSize) : '';
  byId('previous').disabled = !page;
  byId('next').disabled = (page + 1) * pageSize >= glyphs.length;
}
function select(index) {
  fonts.replaceChildren(...collection.map(item => new Option(item.meta.full_name || item.name)));
  fonts.selectedIndex = index;
  page = 0; render();
}
title.oninput = sample.oninput = () => { revision++; };
fonts.onchange = () => { revision++; page = 0; render(); };
byId('previous').onclick = () => { page--; render(); };
byId('next').onclick = () => { page++; render(); };

try {
  await init();
  render();
  window.wasmBindings = {
    workspace_ready:() => true, take_file_request:() => '', project_identity:() => identity,
    project_dirty:() => revision !== saved,
    async import_file(name, source) {
      if (source.length + collection.reduce((n,x)=>n+x.bytes.length,0) > limit) throw Error('This collection exceeds 24 MiB.');
      const entry = await readFace(name, new Uint8Array(source));
      document.fonts.add(entry.face);
      collection.push(entry); select(collection.length - 1); revision++;
      return true;
    },
    async open_project(name, bytes) {
      if (bytes.length > limit * 1.4 + 4096) throw Error('Collection exceeds 24 MiB of fonts.');
      const doc = JSON.parse(new TextDecoder('utf-8',{fatal:true}).decode(bytes));
      if (doc.format !== 'fontcraft.collection/1' || typeof doc.title !== 'string' ||
          typeof doc.specimen !== 'string' || !Array.isArray(doc.fonts) || doc.fonts.length > 128 ||
          doc.fonts.some(x=>typeof x?.name !== 'string' || typeof x.data !== 'string')) throw Error('Invalid FontCraft collection.');
      const entries = [];
      let total = 0;
      for (const font of doc.fonts) {
        const data = Uint8Array.fromBase64(font.data);
        total += data.length;
        if (total > limit) throw Error('Collection exceeds 24 MiB of fonts.');
        entries.push(await readFace(font.name,data));
      }
      for (const entry of collection) document.fonts.delete(entry.face);
      collection = entries;
      for (const entry of collection) document.fonts.add(entry.face);
      title.value = doc.title; sample.value = doc.specimen;
      select(Number.isInteger(doc.selected) && entries[doc.selected] ? doc.selected : 0);
      identity++; saved = ++revision; return true;
    },
    project_snapshot() {
      const data = {format:'fontcraft.collection/1', title:title.value, specimen:sample.value,
        selected:fonts.selectedIndex, fonts:collection.map(({name,bytes})=>({name,data:bytes.toBase64()}))};
      return {bytes:new TextEncoder().encode(JSON.stringify(data)), revision:String(revision)};
    },
    project_saved(stamp) { saved = Number(stamp); return saved === revision; },
    async export_specimen() {
      const entry = current();
      if (!entry) throw Error('Import a font before exporting a specimen.');
      const canvas = document.createElement('canvas'), ctx = canvas.getContext('2d');
      canvas.width = 1600;
      ctx.font = '48px ' + entry.face.family;
      const lines = [];
      for (const paragraph of sample.value.split('\n')) {
        let line = '';
        for (const ch of paragraph) {
          if (line && ctx.measureText(line+ch).width > 1520) { lines.push(line); line=''; }
          line += ch;
        }
        lines.push(line);
      }
      if (lines.length > 100) throw Error('Use 100 specimen lines or fewer for a PNG.');
      canvas.height = 80 + lines.length * 68;
      ctx.fillStyle = '#fff'; ctx.fillRect(0,0,canvas.width,canvas.height);
      ctx.fillStyle = '#161616'; ctx.font = '48px ' + entry.face.family;
      lines.forEach((line,i)=>ctx.fillText(line,40,80+i*68));
      const blob = await new Promise(resolve=>canvas.toBlob(resolve,'image/png'));
      if (!blob) throw Error('Unable to render the specimen.');
      return {name:'Specimen.png', bytes:new Uint8Array(await blob.arrayBuffer())};
    },
  };
} catch (error) { byId('details').dataset.startError = ''; byId('details').textContent = String(error); }
