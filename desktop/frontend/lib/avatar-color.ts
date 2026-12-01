// 没有真实头像时的首字母底色: 按发件人地址 (小写、去空白) 哈希到 1-6 号, 同一地址在所有地方颜色固定。
// 颜色是 globals.css 的 --avatar-N / --avatar-N-foreground, 明暗两套随主题切换。

const AVATAR_COLORS = 6;

/** FNV-1a 32 位; 只求分布均匀, 与安全无关。 */
function hash(s: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

export function avatarColorStyle(email: string): React.CSSProperties {
  const n = (hash(email.trim().toLowerCase()) % AVATAR_COLORS) + 1;
  return { backgroundColor: `var(--avatar-${n})`, color: `var(--avatar-${n}-foreground)` };
}
