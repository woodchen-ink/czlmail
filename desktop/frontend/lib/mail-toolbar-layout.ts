// 并排的邮件顶栏共用一条高度；h-12 不含底边框，保留列表原有的 49px。
export const MAIL_TOOLBAR_ROW = "titlebar border-border box-content flex h-12 shrink-0 items-center border-b";

// 侧栏主按钮与文件夹行同高；不用于手机上的悬浮写信按钮。
// 手机上文件夹列表是抽屉, 行高按手指点按来。
export const MAIL_SIDEBAR_ROW_HEIGHT = "h-8 max-md:h-12 max-md:text-base max-md:[&_svg]:size-5";
