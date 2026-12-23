import type { Bin } from './container.ts';
import {
  index,
  type Json,
  object,
  objects,
  optionalIndex,
  optionalObject,
  present,
  Used,
  whole,
  wholeOr,
} from './json.ts';
import { DATA_FACTOR, DATA_SLACK_BYTES } from './limits.ts';
import { damaged, GlbRefusal, mib, quoted, unreadableLayout, unsupportedExtension } from './refusal.ts';

const COMPONENT_BYTES = new Map<unknown, number>([
  [5120, 1],
  [5121, 1],
  [5122, 2],
  [5123, 2],
  [5125, 4],
  [5126, 4],
]);
const ITEM_SIZE = new Map<unknown, number>([
  ['SCALAR', 1],
  ['VEC2', 2],
  ['VEC3', 3],
  ['VEC4', 4],
  ['MAT2', 4],
  ['MAT3', 9],
  ['MAT4', 16],
]);
const UNSIGNED = [5121, 5123, 5125];
const FLOAT = 5126;
const MAX_STRIDE = 252;

/** A view as the loader gets it; `byteOffset` and `byteLength` lie inside the binary chunk. */
export interface View {
  buffer: 0;
  byteOffset: number;
  byteLength: number;
  /** 0 when the items lie next to each other. */
  byteStride: number;
}

export interface Accessor {
  count: number;
  itemSize: number;
  componentType: number;
  unsigned: boolean;
  float: boolean;
  strided: boolean;
  /** Neither in a view nor in a sparse list: what a compressed model has in place of its data. */
  empty: boolean;
  /** As it stands in the file. */
  json: Json;
  /** For the loader, with the view numbers of the file. */
  clean: Json;
  /** What the loader and the graphics card take for it. */
  cost: () => number;
}

/** Memory the loader takes for copies of one kind, held against the file's size: a small file can name the same
 * bytes thousands of times. */
export class Budget {
  #used = 0;
  readonly #max: number;

  constructor(fileSize: number) {
    this.#max = DATA_FACTOR * fileSize + DATA_SLACK_BYTES;
  }

  add(bytes: number): void {
    this.#used += bytes;
    if (!(this.#used <= this.#max)) {
      throw new GlbRefusal(
        'too-much-data',
        `This model unpacks to more than ${mib(this.#max)} of data, far more than the size of its file.`,
      );
    }
  }
}

export function refuseUri(uri: unknown, where: string): GlbRefusal {
  if (typeof uri !== 'string') return damaged('bad-value', where, 'is not a text');
  return /^data:/i.test(uri)
    ? new GlbRefusal('embedded-uri', `The preview does not read data written into the address ${where}.`)
    : new GlbRefusal(
        'external-file',
        `This model keeps a part of itself in another file, ${quoted(uri)}. The preview shows models that are one file.`,
      );
}

/** The bytes of the binary chunk that belong to the model: the one buffer a GLB may have here. */
function bufferLength(root: Json, bin: Bin | null): number {
  const buffers = objects(root, 'buffers');
  buffers.forEach((buffer, i) => {
    if (buffer.uri !== undefined) throw refuseUri(buffer.uri, `buffers[${i}].uri`);
    if (i === 0) return;
    // The place compressed data would be unpacked to.
    const extension = Object.keys(optionalObject(buffer.extensions, `buffers[${i}].extensions`) ?? {})[0];
    if (extension !== undefined) throw unsupportedExtension(extension);
    throw damaged('bad-reference', `buffers[${i}]`, 'has no data');
  });
  const first = buffers[0];
  if (first === undefined) return 0;
  const length = whole(first.byteLength, 'buffers[0].byteLength');
  if (length > (bin?.length ?? 0)) throw damaged('out-of-bounds', 'buffers[0]', 'is longer than its data');
  return length;
}

/** The views and accessors of a file, every one of them inside the data that is there. What is used is counted
 * against the budget and goes to the loader; the rest stays behind. */
export class Buffers {
  readonly views: View[];
  readonly #accessors: Accessor[];
  readonly #size: number;
  readonly #copied: Budget;
  readonly #unpacked: Budget;
  /** The loader shares one array between the accessors of an interleaved view that start in the same row. */
  readonly #interleaved = new Set<string>();
  readonly #usedViews = new Used((i) => {
    const view = this.views[i] as View;
    this.#copied.add(view.byteLength);
    return view;
  });
  readonly #zeros = new Map<number, number>();
  readonly #usedAccessors = new Used((i) => this.#take(this.#accessors[i] as Accessor));

  constructor(root: Json, bin: Bin | null, fileSize: number) {
    this.#size = bufferLength(root, bin);
    this.#copied = new Budget(fileSize);
    this.#unpacked = new Budget(fileSize);
    this.views = checkViews(root, this.#size);
    this.#accessors = objects(root, 'accessors').map((json, i) => this.#check(json, `accessors[${i}]`, fileSize));
  }

  /** The accessor `value` names, without using it. */
  get(value: unknown, where: string): Accessor {
    return this.#accessors[index(value, this.#accessors.length, where)] as Accessor;
  }

  /** The number under which the loader finds the accessor `value` names. */
  use(value: unknown, where: string): number {
    return this.#usedAccessors.add(index(value, this.#accessors.length, where));
  }

  /** The number of an accessor of `count` places that are all zero, which no file needs to hold. */
  zeros(count: number): number {
    let at = this.#zeros.get(count);
    if (at === undefined) {
      this.#unpacked.add(count * 12);
      at = this.#usedAccessors.list.push({ componentType: FLOAT, type: 'VEC3', count }) - 1;
      this.#zeros.set(count, at);
    }
    return at;
  }

  useView(at: number): number {
    return this.#usedViews.add(at);
  }

  json(): Json {
    return {
      buffers: [{ byteLength: this.#size }],
      bufferViews: this.#usedViews.list.map((view) => present({ ...view, byteStride: view.byteStride || undefined })),
      accessors: this.#usedAccessors.list,
    };
  }

  #take(accessor: Accessor): Json {
    this.#unpacked.add(accessor.cost());
    const { clean } = accessor;
    const inView = (part: Json): Json => ({ ...part, bufferView: this.useView(part.bufferView as number) });
    const sparse = clean.sparse as Json | undefined;
    return present({
      ...(clean.bufferView === undefined ? clean : inView(clean)),
      sparse: sparse && { ...sparse, indices: inView(sparse.indices as Json), values: inView(sparse.values as Json) },
    });
  }

  #check(json: Json, where: string, fileSize: number): Accessor {
    const componentBytes = COMPONENT_BYTES.get(json.componentType);
    const itemSize = ITEM_SIZE.get(json.type);
    if (componentBytes === undefined) throw damaged('bad-value', `${where}.componentType`, 'is unknown');
    if (itemSize === undefined) throw damaged('bad-value', `${where}.type`, 'is unknown');
    const count = whole(json.count, `${where}.count`);
    if (count > fileSize) throw damaged('out-of-bounds', where, 'has more items than the file has bytes');
    const byteOffset = wholeOr(json.byteOffset, 0, `${where}.byteOffset`);
    if (byteOffset % componentBytes !== 0) throw damaged('bad-value', `${where}.byteOffset`, 'is not aligned');
    const itemBytes = componentBytes * itemSize;

    const bufferView = optionalIndex(json.bufferView, this.views.length, `${where}.bufferView`);
    const sparse = optionalObject(json.sparse, `${where}.sparse`);
    let cost = () => count * itemBytes;
    let strided = false;
    if (bufferView !== undefined) {
      const view = this.views[bufferView] as View;
      const stride = view.byteStride || itemBytes;
      if (stride < itemBytes || stride % componentBytes !== 0) {
        throw damaged('bad-value', `bufferViews[${bufferView}].byteStride`, `does not fit ${where}`);
      }
      const end = count === 0 ? byteOffset : byteOffset + (count - 1) * stride + itemBytes;
      if (end > view.byteLength) throw damaged('out-of-bounds', where, 'reaches past the end of its data');
      strided = stride !== itemBytes;
      if (strided) {
        const row = Math.floor(byteOffset / stride);
        const key = `${bufferView}:${json.componentType}:${row}:${count}`;
        cost = () => {
          this.#wholeRows(view, (row + count) * stride, where);
          if (this.#interleaved.has(key)) return 0;
          this.#interleaved.add(key);
          return count * stride;
        };
      }
    }
    if (sparse !== undefined) {
      if (itemSize > 4) throw damaged('bad-value', `${where}.sparse`, 'is used on a matrix');
      // three.js would write into the wrong places.
      if (strided) throw unreadableLayout(where);
      cost = () => 2 * count * itemBytes;
    }
    const normalized = json.normalized;
    if (normalized !== undefined && typeof normalized !== 'boolean') {
      throw damaged('bad-value', `${where}.normalized`, 'is neither true nor false');
    }
    return {
      count,
      itemSize,
      componentType: json.componentType as number,
      unsigned: UNSIGNED.includes(json.componentType as number),
      float: json.componentType === FLOAT,
      strided,
      empty: bufferView === undefined && sparse === undefined,
      json,
      clean: present({
        bufferView,
        byteOffset: byteOffset || undefined,
        componentType: json.componentType,
        normalized,
        type: json.type,
        count,
        sparse: sparse && checkSparse(sparse, count, itemBytes, componentBytes, this.views, `${where}.sparse`),
      }),
      cost,
    };
  }

  /** The loader reads the last row of an interleaved view whole, where glTF lets it end after its last item: the view
   * is made longer, over bytes of the file that nothing reads as a vertex. */
  #wholeRows(view: View, needed: number, where: string): void {
    if (needed <= view.byteLength) return;
    if (view.byteOffset + needed > this.#size) throw unreadableLayout(where);
    view.byteLength = needed;
  }
}

function checkViews(root: Json, size: number): View[] {
  const buffers = objects(root, 'buffers').length;
  return objects(root, 'bufferViews').map((view, i) => {
    const where = `bufferViews[${i}]`;
    index(view.buffer, buffers, `${where}.buffer`);
    const byteOffset = wholeOr(view.byteOffset, 0, `${where}.byteOffset`);
    const byteLength = whole(view.byteLength, `${where}.byteLength`);
    const byteStride = wholeOr(view.byteStride, 0, `${where}.byteStride`);
    if (byteStride > MAX_STRIDE) throw damaged('bad-value', `${where}.byteStride`, 'is too large');
    if (byteOffset > size || byteLength > size - byteOffset) {
      throw damaged('out-of-bounds', where, 'reaches past the end of its data');
    }
    return { buffer: 0, byteOffset, byteLength, byteStride };
  });
}

function checkSparse(
  sparse: Json,
  count: number,
  itemBytes: number,
  componentBytes: number,
  views: View[],
  where: string,
): Json {
  const changed = whole(sparse.count, `${where}.count`);
  if (changed > count) throw damaged('out-of-bounds', where, 'changes more items than there are');
  const indices = object(sparse.indices, `${where}.indices`);
  const indexBytes = COMPONENT_BYTES.get(indices.componentType);
  if (indexBytes === undefined || !UNSIGNED.includes(indices.componentType as number)) {
    throw damaged('bad-value', `${where}.indices.componentType`, 'is unknown');
  }
  const parts: [string, Json, number, number][] = [
    ['indices', indices, indexBytes, indexBytes],
    ['values', object(sparse.values, `${where}.values`), itemBytes, componentBytes],
  ];
  const clean: Json = { count: changed };
  for (const [name, part, bytes, alignment] of parts) {
    const at = `${where}.${name}`;
    const bufferView = index(part.bufferView, views.length, `${at}.bufferView`);
    const offset = wholeOr(part.byteOffset, 0, `${at}.byteOffset`);
    if (offset % alignment !== 0) throw damaged('bad-value', `${at}.byteOffset`, 'is not aligned');
    if (offset + changed * bytes > (views[bufferView] as View).byteLength) {
      throw damaged('out-of-bounds', at, 'reaches past the end of its data');
    }
    clean[name] = { bufferView, byteOffset: offset };
  }
  (clean.indices as Json).componentType = indices.componentType;
  return clean;
}
