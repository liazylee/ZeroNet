// Every text of the page, in both languages. {0}, {1} are filled in.
const WORDS = {
  language: ["中文", "English"],
  leave: ["Sign out", "退出"],
  unclear: [
    "The server did not answer, so it is not clear what was done. See below, and do the rest again.",
    "服务器没有响应，不确定刚才的操作完成了多少。请查看下面的结果，没完成的再做一次。",
  ],
  left_out: ["A space is missing. {0}", "有空间没有启用。{0}"],
  offline: ["No answer from the server. Trying again.", "服务器没有响应，正在重试。"],

  busy: [
    "Too many requests, or too many wrong passwords for this name. Trying again, for at most a minute.",
    "请求太多，或者这个账号名的密码错了太多次。正在重试，最多一分钟后恢复。",
  ],
  account_name: ["Account", "账号名"],
  password: ["Password", "密码"],
  account_help: [
    "No account? An admin of this server can send you an invitation. The password never leaves this page.",
    "没有账号？请向这台服务器的管理员要一个邀请链接。密码不会离开本页面。",
  ],
  account_wrong: [
    "Wrong name or password, or it was changed, or this is not your server. The password was not sent.",
    "账号名或密码不正确，或者密码已更改，也可能对方不是您的服务器。密码没有发出。",
  ],
  use_token: ["Sign in with the admin token", "用管理令牌登录"],
  use_account: ["Sign in with an account", "用账号登录"],

  invitation_loading: ["Looking at the invitation.", "正在读取邀请。"],
  invitation_wrong: [
    "This invitation does not work: it was used or withdrawn, or it is older than seven days. Ask for a new one. If you have registered with it already, sign in.",
    "这个邀请不能用了：已经用过、被撤回，或者超过了七天。请再要一个。如果已经用它注册过，直接登录即可。",
  ],
  try_again: ["Try again", "重试"],
  register_title: ["Create your account", "创建账号"],
  register: ["Register", "注册"],
  register_user: [
    "With it you can make spaces of your own and add devices to them. The admins of this server can see and change them too.",
    "有了账号就可以创建自己的空间，并添加设备。这台服务器的管理员也能看到和修改您的空间。",
  ],
  register_admin: [
    "This account will be an admin: it can change every space and every account on this server.",
    "这是管理员账号：可以管理这台服务器上的所有空间和账号。",
  ],
  reset_title: ["Choose a new password", "设置新密码"],
  reset_help: [
    "The old one stops working at once, on all browsers.",
    "设置后旧密码立即失效，所有浏览器都要重新登录。",
  ],
  account_name_help: [
    "Lowercase letters, digits and hyphens. It cannot be changed later.",
    "小写字母、数字和连字符，以后不能改。",
  ],
  new_password: ["New password", "新密码"],
  password_again: ["The same again", "再输入一次"],
  password_help: [
    "At least {0} characters, and none that you use elsewhere.",
    "至少 {0} 个字符，不要用在别处用过的密码。",
  ],
  password_differs: ["The two passwords differ.", "两次输入的密码不一样。"],
  suggest: ["Suggest a strong one", "生成一个安全的密码"],

  accounts: ["Accounts", "账号管理"],
  my_account: ["Account {0}", "我的账号 {0}"],
  made_by: ["made by {0}", "由 {0} 创建"],
  invite_title: ["Invite somebody", "邀请"],
  invite_help: [
    "There is no other way to an account. Each link is good for one person and seven days.",
    "没有邀请就不能注册。每个链接只能用一次，七天内有效。",
  ],
  role: ["Role", "角色"],
  role_user: ["User", "普通用户"],
  role_user_help: [
    "Makes up to 5 spaces, and sees only those.",
    "最多创建 5 个空间，只能看到自己创建的。",
  ],
  role_user_self: [
    "You see the spaces that you have made, up to 5. The admins of this server see them too.",
    "您能看到自己创建的空间，最多 5 个。这台服务器的管理员也能看到它们。",
  ],
  role_admin: ["Admin", "管理员"],
  role_admin_help: [
    "Everything: all spaces, all accounts and invitations.",
    "可以做任何事：所有空间、账号和邀请。",
  ],
  role_admin_self: ["You are an admin of this server.", "您是这台服务器的管理员。"],
  invite: ["Make a link", "生成邀请链接"],
  link_new: ["New account", "新账号"],
  link_for: ["New password for {0}", "{0} 的新密码"],
  link_help: [
    "Shown only now. Send it on a way you trust: whoever opens it first has the account.",
    "只显示这一次。请通过可信渠道发送，谁先打开使用，账号就是谁的。",
  ],
  link_local: [
    "You have this page through a tunnel, so this link works on this computer only. For others, replace the beginning by the public address of this page.",
    "您是通过隧道打开本页面的，这个链接只在这台电脑上有效。发给别人之前，请把开头换成本页面的公开地址。",
  ],
  open_invitations: ["Not used yet", "还没有使用的邀请"],
  number: ["No.", "编号"],
  what_for: ["For", "用途"],
  expires: ["Good until", "有效期至"],
  withdraw: ["Withdraw", "撤回"],
  who_has_one: ["All accounts", "所有账号"],
  no_accounts: ["None yet.", "还没有账号。"],
  that_is_you: ["(you)", "（您）"],
  account_state: ["Sign-in", "登录"],
  can_sign_in: ["possible", "正常"],
  locked: [
    "needs a link for a new password",
    "需要用链接设置新密码",
  ],
  password_link: ["Link for a new password", "重设密码链接"],
  remove_account_ask: [
    "Remove the account {0}? It cannot sign in any more, and its invitations are withdrawn. Its spaces and their devices stay, and only admins can change them then. {0} still knows the keys of those spaces, so replace them if you do not trust {0}.",
    "移除账号 {0}？它将不能再登录，它发出的邀请也会撤回。它的空间和设备会保留，以后只有管理员能管理。{0} 仍然知道这些空间的密钥，如果不再信任，请更换空间密钥。",
  ],
  change_password: ["Change the password", "修改密码"],
  old_password: ["Password until now", "当前密码"],
  old_password_wrong: ["The password until now is not right.", "当前密码不正确。"],
  password_changed: [
    "Changed. Every other browser has to sign in again.",
    "已修改。其他浏览器需要重新登录。",
  ],

  token_title: ["Admin token", "管理令牌"],
  token_help: [
    "It is in the file admin.token on the server. It never leaves this page, which forgets it when you close or reload it.",
    "令牌在服务器的 admin.token 文件里。它不会离开本页面，关闭或刷新页面后需要重新输入。",
  ],
  token_wrong: [
    "Whoever answers at this address does not know this token. It is wrong or was replaced, or this is not your server. The token was not sent.",
    "这个地址上应答的程序不认识这个令牌：令牌不正确或已更换，或者对方不是您的服务器。令牌没有发出。",
  ],
  stay: ["Stay signed in on this browser", "在这个浏览器上保持登录"],
  stay_help: [
    "Not on a computer that others use too. The browser keeps a key made from what you type here, until you sign out.",
    "多人共用的电脑不要勾选。浏览器会保存由您的输入生成的密钥，直到您退出。",
  ],
  not_kept: [
    "This browser cannot keep the key. You will have to sign in again next time.",
    "这个浏览器无法保存密钥，下次需要重新登录。",
  ],
  not_forgotten: [
    "This page has forgotten the key, but the browser's store could not be opened to delete it there. Delete this site's data in the browser's settings.",
    "本页面已经忘记密钥，但没能从浏览器的存储中删除。请在浏览器设置里清除本网站的数据。",
  ],
  sign_in: ["Sign in", "登录"],

  networks: ["Spaces", "空间"],
  new_network: ["New space", "新建空间"],
  name: ["Name", "名称"],
  name_help: ["Lowercase letters, digits and hyphens", "小写字母、数字和连字符"],
  name_wrong: [
    "\u201c{0}\u201d cannot be used. Only a-z, 0-9 and hyphens in between are allowed, for example my-home.",
    "\u201c{0}\u201d不能用。只能用小写字母 a-z、数字 0-9 和中间的连字符 -，例如 my-home。",
  ],
  who_enters: ["Who may enter", "谁可以加入"],
  suggested: [" (suggested)", "（推荐）"],
  by_key: ["Whoever has the key", "有密钥就能加入"],
  by_key_help: [
    "Good for your own devices. At most 20 enter in an hour, the next ones wait for you.",
    "适合自己的设备。每小时最多自动加入 20 台，超出的等您批准。",
  ],
  by_approval: ["Each device after you approve it", "每台设备都要您批准"],
  by_approval_help: [
    "With the key, a device can only ask. You compare its fingerprint and decide.",
    "有密钥只能申请。您核对指纹后决定。",
  ],
  members_may: ["What devices may do with each other", "设备之间可以做什么"],
  may_nothing: ["Nothing", "什么都不可以"],
  may_nothing_help: ["Only what you allow with a rule.", "只有您添加的规则才算数。"],
  may_ping: ["Ping", "互相 ping"],
  may_ping_help: [
    "They can see whether another one is there. Everything else needs a rule.",
    "可以看到对方是否在线，其他访问仍需要规则。",
  ],
  may_everything: ["Everything", "全部允许"],
  may_everything_help: [
    "Every program on each device can be reached from all others, as in a home network.",
    "每台设备上的所有服务都能被其他设备访问，和家里的局域网一样。",
  ],
  advanced: ["Advanced", "高级"],
  prefix: ["Addresses", "虚拟网段"],
  prefix_help: [
    "A private block that none of the devices uses already. It cannot be changed later.",
    "选一个所有设备都没有在用的私有网段，创建后不能修改。",
  ],
  create: ["Create", "创建"],
  cancel: ["Cancel", "取消"],

  settings: ["Settings of this space", "空间设置"],
  save: ["Save", "保存"],
  replace_key: ["Replace the key", "更换密钥"],
  replace_help: [
    "Do this if somebody may have the key who should not. With the old one, devices can only ask from then on. Members stay, and notice nothing.",
    "密钥可能落到别人手里时使用。更换后，旧密钥只能用来申请。已加入的设备不受影响。",
  ],
  replace_ask: [
    "Make a new key? The old one lets nobody in any more.",
    "生成新的密钥？旧密钥将不能再直接加入。",
  ],
  delete_space: ["Delete this space", "删除空间"],
  delete_help: [
    "It has no members. Its rules and its key are gone after that. The server keeps the file aside.",
    "这个空间没有成员。删除后规则和密钥都会失效，服务器会把文件另存一份。",
  ],
  delete_members: ["Remove all its devices first.", "请先移除所有设备。"],
  delete_first: [
    "This is the first space. It knows who the admin is, so it stays.",
    "这是第一个空间，管理员信息在里面，不能删除。",
  ],
  delete_ask: ["Delete the space {0}?", "删除空间 {0}？"],

  waiting: ["Waiting for approval", "等待批准"],
  waiting_help: [
    "Compare each fingerprint with the one that the device itself shows. If they differ, do not approve.",
    "逐台核对指纹，要和那台设备自己显示的完全一致。不一致就不要批准。",
  ],
  waiting_key: [
    "In this space, whoever has the key is in at once. These have shown no valid key, or 20 others came with it within the hour. The log says which.",
    "这个空间有密钥就能直接加入。还在等待的设备，要么没有出示有效的密钥，要么是一小时内已有 20 台凭密钥加入。日志里有具体原因。",
  ],
  reject_all: ["Reject all", "全部拒绝"],
  reject_all_ask: [
    "Reject all {0} devices that wait? You can still let one in later, under \u201cRejected and removed\u201d.",
    "拒绝全部 {0} 台等待的设备？以后仍可在“已拒绝和已移除”里批准其中的设备。",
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
  space_key: ["The key of this space", "空间密钥"],
  key_loading: ["Asking for the key.", "正在读取密钥。"],
  key_opens: [
    "Whoever has it is in. Treat it like a password: send it only on a way you trust.",
    "有它就能加入。请像密码一样保管，只通过可信渠道发送。",
  ],
  key_asks: [
    "Whoever has it can ask, and you decide. Still send it only on a way you trust, because a changed key leads into another space.",
    "有它就能申请，由您决定是否批准。仍请通过可信渠道发送，被改过的密钥会让设备进入别人的空间。",
  ],
  step_get: ["Get MeshNet on the device.", "在设备上安装 MeshNet。"],
  download_for: ["Download for {0}", "下载 {0} 版"],
  no_downloads: [
    "The installers are not on this server. Ask whoever runs it.",
    "这台服务器上没有放安装包，请向管理服务器的人索取。",
  ],
  unsigned_macos: [
    "macOS refuses the installer at first, because Apple does not know who made it. Then open System Settings, Privacy & Security, and press Open Anyway.",
    "macOS 会先拦下安装包，因为它没有经过 Apple 认证。这时打开“系统设置 › 隐私与安全性”，点“仍要打开”。",
  ],
  unsigned_windows: [
    "If Windows warns of an unknown app: More info, Run anyway.",
    "如果 Windows 提示未知应用：点“更多信息”，再点“仍要运行”。",
  ],
  step_paste: ["Open MeshNet there, and paste the key.", "在那台设备上打开 MeshNet，粘贴密钥。"],
  step_approve: [
    "Come back here, compare the fingerprint, and approve it.",
    "回到本页面，核对指纹后批准。",
  ],
  linux_get: [
    "Run the one command for the device's CPU. uname -m says x86_64 for x64, aarch64 for ARM64.",
    "按设备的处理器选一行命令运行。uname -m 显示 x86_64 就用 x64，显示 aarch64 就用 ARM64。",
  ],
  linux_get_root: [
    "The same packages, for systems without curl and sudo. Run one command as root.",
    "安装包相同，用于没有 curl 和 sudo 的系统。以 root 登录后选一行运行。",
  ],
  linux_unpacked: [
    "Unpack the MeshNet package on the device, and run this beside the folder:",
    "在设备上解开 MeshNet 安装包，在解开的位置运行：",
  ],
  linux_installed: [
    "If MeshNet is installed on a Linux device already (as root, leave out sudo):",
    "如果 Linux 设备上已经安装过 MeshNet（用 root 登录时去掉 sudo）：",
  ],
  copy: ["Copy", "复制"],
  copied: ["Copied", "已复制"],
  no_public_join: [
    "This key works only where the server's address {0} can be reached. For other devices, set join in control.toml.",
    "这个密钥只在能访问 {0} 的地方有效。要让其他设备加入，请在 control.toml 里设置 join。",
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
  also_replace: [
    "Also replace the key. Do this if you do not trust the device any more: with the old key it could come back as a new one.",
    "同时更换密钥。如果不再信任这台设备，请勾选：它可以用旧密钥以新设备的身份再次加入。",
  ],
  minutes: ["{0} min", "{0} 分钟"],
  hours: ["{0} h", "{0} 小时"],

  rules: ["Who may do what", "访问规则"],
  rules_help: [
    "What neither a rule nor the settings of the space allow is forbidden. Answers need no rule of their own. A device uses a change after about five seconds.",
    "规则和空间设置都没有允许的，一律禁止。回应不需要单独的规则。设备约五秒内收到变化。",
  ],
  no_rules: ["No rules: the members cannot reach each other.", "没有规则，成员之间互相访问不了。"],
  anyway_ping: [
    "All members may ping each other. This is a setting of the space.",
    "所有成员可以互相 ping，这是空间设置里允许的。",
  ],
  anyway_everything: [
    "All members may do everything with each other. This is a setting of the space, so rules change nothing for them.",
    "成员之间全部允许，这是空间设置里定的，添加规则不会改变成员之间的访问。",
  ],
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
    "Some devices know a newer state of this space than the server. An old backup was probably put back. Stop the server and run: meshnet-control restored <folder>",
    "有设备持有比服务器更新的空间状态，可能是恢复了旧备份。请停止服务器并运行：meshnet-control restored <目录>",
  ],
};

// What the server refuses, by its word for programs. In English it says it itself.
const REFUSALS = {
  bad_name: "这个名称不能用。只能用小写字母 a-z、数字 0-9 和中间的连字符 -，最多 63 个字符。",
  bad_prefix: "这个网段不能用。请填一个私有网段，例如 10.77.0.0/24，里面不能有中继或 STUN 服务器的地址。",
  name_taken: "这个名称已经在用，请换一个。",
  too_many_networks: "空间数量已到上限，一台服务器最多 32 个。",
  too_many_of_yours: "您的空间数量已到上限，每个账号最多 5 个。",
  too_many_today: "今天创建的空间太多了，每个账号每天最多 20 个，请明天再试。",
  account_name_taken: "这个账号名已经有人用了，请换一个。",
  unknown_account: "没有这个账号，可能刚被移除。",
  unknown_invitation: "这个邀请已经用过、被撤回或过期了。",
  other_account: "这个链接是给另一个账号重设密码用的。",
  replaced_meanwhile: "密码或令牌刚才已经被更改，请重新登录。",
  same_password: "这就是现在的密码，请换一个不同的。",
  not_allowed: "只有管理员可以这样做。",
  has_members: "这个空间里还有设备，请先移除它们。",
  first_network: "第一个空间不能删除，管理员信息在里面。",
  no_such_network: "没有这个空间，可能刚被删除。",
  unknown_device: "没有这台设备。",
  unknown_rule: "没有这条规则，可能刚被删除。",
  wrong_fingerprint: "指纹和这台设备的不一致，没有批准。",
  wrong_state: "这台设备的状态已经变了，请看页面上的最新情况。",
  tunnel_key_taken: "另一台成员设备正在使用相同的隧道密钥，不能批准。",
  no_address: "这个空间没有空闲的虚拟地址了。移除的设备的地址要等租约结束才能再用。",
  no_tls: "设备访问这台服务器时没有 TLS，所以没有密钥。",
  no_join: "控制端不知道设备该用哪个地址，所以没有密钥。请在 control.toml 里设置 join。",
  too_many_requests: "请求太多，请等一分钟再试。",
  internal: "服务器出了问题，详情在它的日志里。",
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

/// Unknown ones stay as the server says them.
export function refusal(error, message) {
  return (LANGUAGES[language] === "zh" && REFUSALS[error]) || message;
}

export function changeLanguage() {
  use(1 - language);
  localStorage.setItem("language", LANGUAGES[language]);
}
