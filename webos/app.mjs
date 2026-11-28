import {mountBinaryStudio} from './binary-studio.mjs';
export function mount(host) {
  return mountBinaryStudio(host, {
    name:'FontCraft', extension:'.fontcraft', openExtensions:['.fontcraft'], imports:['.ttf','.otf'],
    fileExport:{label:'Export specimen', title:'Export specimen image', extension:'.png',
      mime:'image/png', take:'export_specimen', direct:true},
  });
}
