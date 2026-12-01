// 选中态的两种写法 (czl-skill frontend-design: 整行与导航当前项用品牌浅底)。
// hover 是中性半透明的 bg-muted; 选中项悬停时保持浅底, 不被 hover 盖成灰色。

/** 列表选中行: 只换底色, 文字与图标保持原色。 */
export const SELECTED_ROW = "bg-brand-soft hover:bg-brand-soft";

/** 侧栏 / 导航当前项: 文字与图标都用品牌深色。 */
export const SELECTED_NAV = "bg-brand-soft text-brand-strong hover:bg-brand-soft hover:text-brand-strong [&_svg]:text-brand-strong";
