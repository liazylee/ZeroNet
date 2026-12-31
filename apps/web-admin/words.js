// Every text of the page, in both languages. {0}, {1} are filled in.
const WORDS = {
  language: ["中文", "English"],
  leave: ["Sign out", "退出"],
  unclear: [
    "The server did not answer, so it is not clear what was done. See below, and do the rest again.",
    "服务器没有响应，不确定刚才的操作完成了多少。请查看下面的结果，没完成的再做一次。",
  ],
  left_out: ["A network is missing. {0}", "有网络没有启用。{0}"],
  offline: ["The server does not answer. Trying again.", "服务器没有响应，正在重试。"],

  token_title: ["Admin token", "管理令牌"],
  token_help: [
    "It is in the file admin.token on the server. It never leaves this page, which forgets it when you close or reload it.",
    "令牌在服务器的 admin.token 文件里。它不会离开本页面，关闭或刷新页面后需要重新输入。",
  ],
  token_wrong: [
    "Whoever answers at this address does not know this token. It is wrong or was replaced, or this is not your server. The token was not sent.",
    "这个地址上应答的程序不认识这个令牌：令牌不正确或已更换，或者对方不是您的服务器。令牌没有发出。",
  ],
  sign_in: ["Sign in", "登录"],

  networks: ["Networks", "网络"],
  new_network: ["New network", "新建网络"],
  name: ["Name", "名称"],
  name_help: ["Lowercase letters, digits and hyphens", "小写字母、数字和连字符"],
  prefix: ["Addresses", "虚拟网段"],
  prefix_help: [
    "A private block that none of the devices uses already. It cannot be changed later.",
    "选一个所有设备都没有在用的私有网段，创建后不能修改。",
  ],
  create: ["Create", "创建"],
  cancel: ["Cancel", "取消"],

  waiting: ["Waiting for approval", "等待批准"],
  waiting_help: [
    "Compare each fingerprint with the one that the device itself shows. If they differ, do not approve.",
    "逐台核对指纹，要和那台设备自己显示的完全一致。不一致就不要批准。",
  ],
  approve: ["Same fingerprint, approve", "指纹一致，批准"],
  reject: ["Reject", "拒绝"],
  with_ping: ["Also allow ping between it and all members", "同时允许它与所有成员互相 ping"],

  former: ["Rejected and removed", "已拒绝和已移除"],
  former_help: [
    "Approve one to let it in again. It gets a new address and none of its old rules. If its agent has ended, start that again.",
    "批准后可以重新加入，会得到新的虚拟地址，原来的规则不会恢复。如果设备上的 Agent 已退出，需要重新启动。",
  ],

  add_device: ["Add a device", "添加设备"],
  add_help: [
    "Unpack the MeshNet package on the device, and run one command there. Then it appears here.",
    "在设备上解开 MeshNet 安装包，在该目录运行一行命令，设备随后会出现在本页。",
  ],
  install: ["Install, starts with the computer", "安装，开机自动连接"],
  try_it: ["Only try it, until Ctrl-C", "仅试用，按 Ctrl-C 停止"],
  as_admin: ["In PowerShell as administrator", "在管理员 PowerShell 中运行"],
  copy: ["Copy", "复制"],
  copied: ["Copied", "已复制"],
  join_line: ["Join line", "加入行"],
  join_help: [
    "No secret: whoever has it can only ask. Send it on a way you trust, because a changed line leads into another network.",
    "它不是密码，拿到的人只能申请加入。请通过可信渠道发送，被改过的加入行会让设备进入别人的网络。",
  ],
  no_public_join: [
    "This line works only where the server's address {0} can be reached. For other devices, set join in control.toml.",
    "这个加入行只在能访问 {0} 的地方有效。要让其他设备加入，请在 control.toml 里设置 join。",
  ],

  devices: ["Devices", "设备"],
  no_devices: ["No members yet.", "还没有成员。"],
  address: ["Address", "虚拟地址"],
  state: ["Server contact", "与服务器联系"],
  fingerprint: ["Fingerprint", "指纹"],
  online: ["online", "在线"],
  silent: ["last heard {0} ago", "{0}前有联系"],
  never: ["not since the server started", "服务器启动后没有联系"],
  rename: ["Rename", "改名"],
  rename_ask: ["New name for {0}:", "{0} 的新名称："],
  remove: ["Remove", "移除"],
  remove_ask: [
    "Remove {0}? Its rules are deleted, and it loses its address.",
    "移除 {0}？它的规则会被删除，虚拟地址会收回。",
  ],
  seconds: ["{0} s", "{0} 秒"],
  minutes: ["{0} min", "{0} 分钟"],
  hours: ["{0} h", "{0} 小时"],

  rules: ["Who may do what", "访问规则"],
  rules_help: [
    "Everything without a rule is forbidden. Answers need no rule of their own. A device uses a change after about five seconds.",
    "没有规则就不能访问，回应不需要单独的规则。设备约五秒内收到变化。",
  ],
  no_rules: ["No rules: the members cannot reach each other.", "没有规则，成员之间互相访问不了。"],
  from: ["From", "从"],
  to: ["To", "访问"],
  service: ["Service", "服务"],
  port: ["Port", "端口"],
  port_help: ["22 or 5000-5010, empty for all", "如 22 或 5000-5010，留空表示全部"],
  all: ["every member", "所有成员"],
  both_ways: ["Both directions", "双向"],
  allow: ["Allow", "允许"],
  need_two: ["Choose two different devices.", "请选择两台不同的设备。"],
  behind: ["{0} behind {1}", "{1} 后面的 {0}"],
  too_few: ["Rules need two members.", "至少要有两个成员才能添加规则。"],

  log: ["Log", "日志"],
  time: ["Time", "时间"],
  who: ["Who", "操作者"],
  what: ["What", "内容"],

  went_back: [
    "Some devices know a newer state of this network than the server. An old backup was probably put back. Stop the server and run: meshnet-control restored <folder>",
    "有设备持有比服务器更新的网络状态，可能是恢复了旧备份。请停止服务器并运行：meshnet-control restored <目录>",
  ],
};

const LANGUAGES = ["en", "zh"];
let language = LANGUAGES.indexOf(localStorage.getItem("language"));
use(language >= 0 ? language : navigator.language.startsWith("zh") ? 1 : 0);

function use(choice) {
  language = choice;
  document.documentElement.lang = LANGUAGES[language];
}

export function say(word, ...parts) {
  return WORDS[word][language].replace(/\{(\d)\}/g, (_, n) => parts[n]);
}

export function changeLanguage() {
  use(1 - language);
  localStorage.setItem("language", LANGUAGES[language]);
}
