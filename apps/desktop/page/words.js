// Every text of the window, in both languages. {0}, {1} are filled in.
const WORDS = {
  language: ["中文", "English"],
  copy: ["Copy", "复制"],
  copied: ["Copied", "已复制"],
  cancel: ["Cancel", "取消"],
  details: ["In detail: {0}", "详细信息：{0}"],
  service_says: ["The service says: {0}", "服务给出的说明：{0}"],
  footer: [
    "You can close this window. MeshNet goes on in the background.",
    "可以关闭此窗口，MeshNet 会在后台继续运行。",
  ],

  version: ["Version {0}", "版本 {0}"],

  asking: ["Asking the service…", "正在询问后台服务…"],
  asking_help: ["In a moment this window knows how things are.", "稍后会显示当前状态。"],
  broken: ["This window has a problem", "本窗口出现问题"],
  broken_help: [
    "It cannot show how this computer is connected. The service in the background is not affected. The window goes on trying. If it stays like this, close it, open it again, and tell whoever gave you MeshNet.",
    "无法显示这台电脑的连接状态。后台服务不受影响，本窗口会继续尝试。如果一直这样，请关闭后重新打开，并把下面的信息告诉提供 MeshNet 的人。",
  ],

  starting: ["Starting MeshNet…", "正在启动 MeshNet…"],
  starting_help: [
    "The service in the background is on its way. This takes a few seconds.",
    "正在启动后台服务，需要几秒钟。",
  ],
  asking_password: ["Waiting for your permission…", "等待您的许可…"],
  asking_password_help: [
    "The service in the background does not run. macOS asks for an administrator's password to start it.",
    "后台服务没有运行，需要在 macOS 的对话框里输入管理员密码来启动。",
  ],
  password_prompt: [
    "MeshNet wants to start its service in the background.",
    "MeshNet 需要启动后台服务。",
  ],
  not_installed: ["MeshNet is not installed completely", "MeshNet 没有安装完整"],
  not_installed_help: [
    "The service that connects this computer is missing. Open the installer {0} again, then come back.",
    "缺少负责联网的后台服务。请重新运行安装程序 {0}，然后再打开本软件。",
  ],
  not_running: ["The service does not run", "后台服务没有运行"],
  not_running_help: [
    "This computer is not connected. During an update the service comes back by itself. Otherwise press “Start”. If that does not help, restart the computer, and after that install MeshNet again.",
    "这台电脑现在没有连接。如果正在升级，服务会自己恢复，否则请点“启动”。如果没有用，请重启电脑；仍然不行就重新安装 MeshNet。",
  ],
  start_failed: ["The system says: {0}", "系统给出的说明：{0}"],
  start_cancelled: ["Nobody gave the permission.", "没有得到许可。"],
  mac_switched_off: [
    "If it was switched off in System Settings → General → Login Items & Extensions, switch it on there.",
    "如果在“系统设置 → 通用 → 登录项与扩展”里关闭过 MeshNet，请先在那里打开。",
  ],
  start: ["Start", "启动"],
  silent: ["The service does not answer", "后台服务没有响应"],
  silent_help: [
    "It runs, but says nothing. The window goes on asking. If it stays like this, restart the computer.",
    "服务在运行，但没有应答，本窗口会继续询问。如果一直这样，请重启电脑。",
  ],
  no_access: ["This login may not ask the service", "当前登录的用户无权访问后台服务"],
  no_access_help: [
    "Only whoever sits at this computer may, or an administrator.",
    "只有直接使用这台电脑的用户或管理员可以。",
  ],
  misfit: ["The app and the service do not fit together", "软件和后台服务的版本不匹配"],
  misfit_help: [
    "Install MeshNet again, so that both are from the same release. Then open this window again.",
    "请重新安装 MeshNet，让两者来自同一个版本，然后重新打开本窗口。",
  ],

  join_title: ["Join a space", "加入空间"],
  join_help: [
    "A space is a private network of computers. Whoever runs it gives you its key.",
    "空间就是由多台电脑组成的私有网络。密钥由空间的管理员提供。",
  ],
  join_another: ["Join another space", "加入另一个空间"],
  key: ["Key of the space", "空间密钥"],
  key_example: ["Paste it here: mesh.example.org/AQ…", "粘贴到这里，例如 mesh.example.org/AQ…"],
  device_name: ["Name of this computer", "这台电脑的名称"],
  device_name_help: ["Lowercase letters, digits and hyphens", "小写字母、数字和连字符"],
  join: ["Join", "加入"],
  join_another_help: [
    "As soon as it lets this computer in, it takes the place of {0}.",
    "新空间放行后，会取代正在使用的 {0}。",
  ],
  empty_key: ["Paste the key of the space first.", "请先粘贴空间密钥。"],
  no_key: [
    "There is no complete key in this. A key looks like mesh.example.org/AQ… and is about 90 letters long.",
    "这里面没有完整的密钥。密钥形如 mesh.example.org/AQ…，大约 90 个字符。",
  ],
  too_long: [
    "This text is too long. Paste only the key.",
    "这段文字太长了。请只粘贴密钥。",
  ],
  several_keys: [
    "There is more than one key in this. Paste only the one for the space that you want to join.",
    "这里面有多个密钥。请只粘贴要加入的那个空间的密钥。",
  ],
  empty_name: ["Give this computer a name.", "请填写这台电脑的名称。"],
  trust: [
    "Whoever runs a space decides what its devices may reach on this computer.",
    "空间的管理员决定其中的设备可以访问这台电脑上的什么。",
  ],
  no_right_to_join: [
    "This login may only look. Joining is for whoever sits at this computer.",
    "当前用户只能查看。只有直接使用这台电脑的用户才能加入空间。",
  ],

  connecting: ["Connecting to {0}…", "正在连接 {0}…"],
  connecting_help: ["Asking its server for the first time.", "正在首次联系它的服务器。"],
  connecting_trouble: [
    "It did not work yet, and tries again by itself. Check whether this computer can open websites.",
    "还没有连上，会自动重试。请检查这台电脑能否正常上网。",
  ],
  waiting: ["Waiting for approval", "等待批准"],
  waiting_help: [
    "The admin of {0} has to let this computer in. Tell them this fingerprint: their page must show exactly the same.",
    "需要 {0} 的管理员批准这台电脑。请把下面的指纹告诉管理员，必须与管理页面上显示的完全一致。",
  ],
  waiting_then: [
    "Once they have approved it, this computer connects by itself.",
    "批准后会自动连接，不用再做任何操作。",
  ],
  connected: ["Connected", "已连接"],
  paused: ["Paused", "已暂停"],
  paused_help: [
    "Nothing passes until you resume. After a restart, this computer connects again by itself.",
    "恢复之前，不会收发任何数据。电脑重启后会自动重新连接。",
  ],
  pause: ["Pause", "暂停"],
  pause_ask: ["Pause MeshNet?", "暂停 MeshNet？"],
  pause_text: [
    "This computer disconnects at once. If you are working on it from elsewhere through MeshNet, you are cut off, and only somebody who sits at it can resume.",
    "这台电脑会立即断开。如果您正通过 MeshNet 远程操作它，连接会中断，只有坐在这台电脑前的人才能恢复。",
  ],
  pause_more: ["After a restart it connects again by itself.", "电脑重启后会自动重新连接。"],
  resume: ["Resume", "恢复连接"],
  cut_off: ["Lost contact with the server", "与服务器失去联系"],
  cut_off_help: [
    "The server of {0} has been silent for so long that this computer's access has run out. Nothing passes until it answers. Then it goes on by itself.",
    "{0} 的服务器太久没有响应，这台电脑的访问期限已过，暂时不能通信。服务器恢复后会自动继续。",
  ],
  cut_off_do: [
    "Check whether this computer can open websites. If it can, tell the admin.",
    "请检查这台电脑能否正常上网。如果可以，请告诉管理员。",
  ],
  refused: ["The admin has not let this computer in", "管理员没有允许这台电脑加入"],
  refused_help: [
    "The admin of {0} has rejected or removed it. If that was a mistake, ask them to approve it again and tell them this fingerprint. This computer asks again each minute.",
    "{0} 的管理员拒绝或移除了这台电脑。如果是误操作，请对方核对下面的指纹并重新批准。本机每分钟会再询问一次。",
  ],
  failed: ["Something on this computer is in the way", "这台电脑上有问题，无法连接"],
  failed_help: [
    "Often it is another VPN, or a network with the same addresses. The exact reason is below. MeshNet tries again by itself.",
    "常见原因是开着其他 VPN，或者所在网络用了相同的地址，具体原因见下面的说明。MeshNet 会自动重试。",
  ],
  failed_files_help: [
    "MeshNet cannot use its own files on this computer. It tries again by itself. If it stays like this, remove MeshNet together with its keys and spaces, install it again, and join with the key of the space.",
    "MeshNet 无法使用保存在这台电脑上的文件，会自动重试。如果一直这样，请卸载 MeshNet 并同时删除密钥和空间，重新安装后再用空间密钥加入。",
  ],
  problem: ["There is a problem", "出现问题"],
  problem_help: [
    "This window does not know what the service reports. Maybe MeshNet should be installed again.",
    "本窗口不认识服务报告的状态，可能需要重新安装 MeshNet。",
  ],

  this_computer: ["This computer", "这台电脑"],
  address: ["Address", "虚拟地址"],
  space: ["Space", "空间"],
  your_space: ["the space", "空间"],
  look_only: [
    "This login may only look. Changes are for whoever sits at this computer.",
    "当前用户只能查看。只有直接使用这台电脑的用户才能更改。",
  ],

  devices: ["Other devices", "其他设备"],
  no_devices: [
    "None yet. A device appears here when the admin allows something between it and this computer.",
    "还没有。管理员允许某台设备与这台电脑互相访问后，它会出现在这里。",
  ],
  online: ["Online", "在线"],
  offline: ["Offline", "离线"],
  seen: ["last seen {0} ago", "{0}前有联系"],
  never_seen: ["not seen yet", "还没有联系过"],
  direct: ["directly connected", "直接连接"],
  relayed: ["through the relay", "经中继转发"],
  no_way: ["no way to it right now", "暂时没有可用的路径"],
  very_fast: ["very fast ({0} ms)", "非常快（{0} 毫秒）"],
  fast: ["fast ({0} ms)", "快（{0} 毫秒）"],
  slow: ["a bit slow ({0} ms)", "有点慢（{0} 毫秒）"],
  very_slow: ["slow ({0} ms)", "慢（{0} 毫秒）"],
  seconds: ["{0} s", "{0} 秒"],
  minutes: ["{0} min", "{0} 分钟"],
  hours: ["{0} h", "{0} 小时"],
  days: ["{0} d", "{0} 天"],

  notes: ["Worth knowing", "需要留意"],
  relay_away: [
    "The relay cannot be used: {0}. Devices that are directly connected do not notice. The others cannot be reached until it is back.",
    "中继暂时不能用：{0}。直接连接的设备不受影响，其他设备要等中继恢复后才能访问。",
  ],
  relay_trying: ["no connection to it yet", "还没有连上"],
  relay_unreachable: ["it cannot be reached", "连不上"],
  relay_silent: ["it does not answer", "没有响应"],
  relay_not_proven: [
    "whoever answers there cannot prove to be the right one. Tell the admin",
    "应答的程序不能证明自己是正确的中继，请告诉管理员",
  ],
  relay_tls_failed: ["no secure connection came about", "无法建立安全连接"],
  relay_not_a_relay: ["something else answers there. Tell the admin", "那里应答的不是中继，请告诉管理员"],
  relay_login_refused: ["it does not let this computer in. Tell the admin", "它不接受这台电脑，请告诉管理员"],
  clash_same: [
    "This computer is also in the network {0} ({1}), which has the same addresses as the space. Only one of the two works. Leave the other network, or ask the admin for other addresses.",
    "这台电脑还连着网络 {0}（{1}），它的地址与空间相同，两者只有一个能用。请断开那个网络，或请管理员更换网段。",
  ],
  clash_inside_ours: [
    "This computer is also in the network {0} ({1}). Devices of the space with those addresses cannot be reached. Leave the other network, or ask the admin for other addresses.",
    "这台电脑还连着网络 {0}（{1}）。空间里使用这些地址的设备会访问不到。请断开那个网络，或请管理员更换网段。",
  ],
  clash_around_ours: [
    "This computer is also in the network {0} ({1}). MeshNet works, but computers of that network with the addresses of the space cannot be reached.",
    "这台电脑还连着网络 {0}（{1}）。MeshNet 不受影响，但那个网络里与空间地址相同的电脑会访问不到。",
  ],
  several_cards: ["several connections", "多个连接"],

  joining: ["Next: {0}", "即将切换到 {0}"],
  joining_stays: [
    "{0} stays in use until the new space has let this computer in.",
    "新空间批准这台电脑之前，会继续使用 {0}。",
  ],
  joining_replaces: [
    "It takes the place of {0} as soon as it lets this computer in.",
    "新空间放行后，会取代 {0}。",
  ],
  spaces: ["Spaces", "空间"],
  spaces_help: [
    "This computer uses one at a time, and remembers the others.",
    "同一时间只使用一个空间，其他的会记住。",
  ],
  in_use: ["in use", "使用中"],
  comes_next: ["comes next", "等待切换"],
  use: ["Switch to it", "切换"],
  use_ask: ["Switch to {0}?", "切换到 {0}？"],
  use_text: [
    "As soon as {0} lets this computer in, it leaves {1}, and the devices there cannot be reached any more. If you are working on this computer from elsewhere through {1}, you are cut off then.",
    "{0} 放行后，这台电脑会离开 {1}，不能再访问其中的设备。如果您正通过 {1} 远程操作这台电脑，连接会在那时中断。",
  ],
  use_more: ["You can switch back in the same way.", "以后可以用同样的方法切换回来。"],
  remove: ["Remove", "移除"],
  remove_ask: ["Remove {0}?", "移除 {0}？"],
  remove_in_use: [
    "From now on its devices cannot be reached. To come back you need its key again.",
    "会立即断开，不能再访问其中的设备。以后要重新加入，需要再次输入密钥。",
  ],
  remove_other: [
    "This computer forgets it. To come back you need its key again.",
    "这台电脑会忘记它。以后要重新加入，需要再次输入密钥。",
  ],
  remove_tell: [
    "The admin still sees this computer until they remove it.",
    "管理员那边仍会显示这台电脑，直到对方移除它。",
  ],

  not_done: [
    "The service did not answer, so it is not clear whether this was done. This window shows it as soon as the service answers again.",
    "后台服务没有响应，不确定刚才的操作是否完成。服务恢复后，本窗口会显示结果。",
  ],
  refused_not_allowed: ["This login may only look.", "当前用户只能查看，不能更改。"],
  refused_bad_key: [
    "This is not a complete key. Copy it again, from the first to the last character.",
    "密钥不完整或有误，请重新完整复制一次。",
  ],
  refused_bad_name: [
    "This name does not work. Use 1 to 63 lowercase letters, digits and hyphens, with no hyphen at the ends.",
    "名称不可用。请用 1 到 63 个小写字母、数字和连字符，开头和结尾不能是连字符。",
  ],
  refused_no_space: ["This computer is in no space.", "这台电脑没有加入任何空间。"],
  refused_unknown_space: [
    "This computer does not remember that space any more.",
    "这台电脑已经不记得那个空间了。",
  ],
  refused_not_understood: [
    "The app and the service do not fit together. Install MeshNet again.",
    "软件和后台服务的版本不匹配，请重新安装 MeshNet。",
  ],
  refused_failed: ["It could not be saved: {0}", "无法保存：{0}"],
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
