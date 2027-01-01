//! 中文拼音检索键生成（供索引预生成检索键使用，查询阶段不即时计算）。
//!
//! - 首字母：一级汉字按 GB2312 一级汉字表（拼音序）分组，表内 3755 个常用汉字覆盖绝大多数
//!   应用名与文件名；少量生僻字与多音字通过 `EXTRA` 覆盖。
//! - 全拼：基于 `pinyin` 数据表逐字生成全拼字母串（无音调），并展开常见多音字组合，
//!   使「全拼」与「首字母」均可命中。
//!
//! `initials()` / `full_pinyin()` 在建立索引时调用一次，结果缓存到索引项中。

use pinyin::ToPinyinMulti;
use std::sync::OnceLock;

/// 全拼检索键最多保留的变体数（主读音组合 + 多音字替换组合），避免索引膨胀。
const MAX_FULL_PINYIN_VARIANTS: usize = 8;

/// GB2312 一级汉字按拼音首字母分组；每组内字符顺序沿用 GB2312 一级汉字表。
const GROUPS: &[(char, &str)] = &[
    (
        'a',
        "啊阿埃挨哎唉哀皑癌蔼矮艾碍爱隘鞍氨安俺按暗岸胺案肮昂盎凹敖熬翱袄傲奥懊澳",
    ),
    (
        'b',
        "芭捌扒叭吧笆八疤巴拔跋靶把耙坝霸罢爸白柏百摆佰败拜稗斑班搬扳般颁板版扮拌伴瓣半办绊邦帮梆榜膀绑棒磅蚌镑傍谤苞胞包褒剥薄雹保堡饱宝抱报暴豹鲍爆杯碑悲卑北辈背贝钡倍狈备惫焙被奔苯本笨崩绷甭泵蹦迸逼鼻比鄙笔彼碧蓖蔽毕毙毖币庇痹闭敝弊必辟壁臂避陛鞭边编贬扁便变卞辨辩辫遍标彪膘表鳖憋别瘪彬斌濒滨宾摈兵冰柄丙秉饼炳病并玻菠播拨钵波博勃搏铂箔伯帛舶脖膊渤泊驳捕卜哺补埠不布步簿部怖",
    ),
    (
        'c',
        "擦猜裁材才财睬踩采彩菜蔡餐参蚕残惭惨灿苍舱仓沧藏操糙槽曹草厕策侧册测层蹭插叉茬茶查碴搽察岔差诧拆柴豺搀掺蝉馋谗缠铲产阐颤昌猖场尝常长偿肠厂敞畅唱倡超抄钞朝嘲潮巢吵炒车扯撤掣彻澈郴臣辰尘晨忱沉陈趁衬撑称城橙成呈乘程惩澄诚承逞骋秤吃痴持匙池迟弛驰耻齿侈尺赤翅斥炽充冲虫崇宠抽酬畴踌稠愁筹仇绸瞅丑臭初出橱厨躇锄雏滁除楚础储矗搐触处揣川穿椽传船喘串疮窗幢床闯创吹炊捶锤垂春椿醇唇淳纯蠢戳绰疵茨磁雌辞慈瓷词此刺赐次聪葱囱匆从丛凑粗醋簇促蹿篡窜摧崔催脆瘁粹淬翠村存寸磋撮搓措挫错",
    ),
    (
        'd',
        "搭达答瘩打大呆歹傣戴带殆代贷袋待逮怠耽担丹单郸掸胆旦氮但惮淡诞弹蛋当挡党荡档刀捣蹈倒岛祷导到稻悼道盗德得的蹬灯登等瞪凳邓堤低滴迪敌笛狄涤翟嫡抵底地蒂第帝弟递缔颠掂滇碘点典靛垫电佃甸店惦奠淀殿碉叼雕凋刁掉吊钓调跌爹碟蝶迭谍叠丁盯叮钉顶鼎锭定订丢东冬董懂动栋侗恫冻洞兜抖斗陡豆逗痘都督毒犊独读堵睹赌杜镀肚度渡妒端短锻段断缎堆兑队对墩吨蹲敦顿囤钝盾遁掇哆多夺垛躲朵跺舵剁惰堕",
    ),
    ('e', "蛾峨鹅俄额讹娥恶厄扼遏鄂饿恩而儿耳尔饵洱二贰"),
    (
        'f',
        "发罚筏伐乏阀法珐藩帆番翻樊矾钒繁凡烦反返范贩犯饭泛坊芳方肪房防妨仿访纺放菲非啡飞肥匪诽吠肺废沸费芬酚吩氛分纷坟焚汾粉奋份忿愤粪丰封枫蜂峰锋风疯烽逢冯缝讽奉凤佛否夫敷肤孵扶拂辐幅氟符伏俘服浮涪福袱弗甫抚辅俯釜斧脯腑府腐赴副覆赋复傅付阜父腹负富讣附妇缚咐",
    ),
    (
        'g',
        "噶嘎该改概钙盖溉干甘杆柑竿肝赶感秆敢赣冈刚钢缸肛纲岗港杠篙皋高膏羔糕搞镐稿告哥歌搁戈鸽胳疙割革葛格蛤阁隔铬个各给根跟耕更庚羹埂耿梗工攻功恭龚供躬公宫弓巩汞拱贡共钩勾沟苟狗垢构购够辜菇咕箍估沽孤姑鼓古蛊骨谷股故顾固雇刮瓜剐寡挂褂乖拐怪棺关官冠观管馆罐惯灌贯光广逛瑰规圭硅归龟闺轨鬼诡癸桂柜跪贵刽辊滚棍锅郭国果裹过",
    ),
    (
        'h',
        "哈骸孩海氦亥害骇酣憨邯韩含涵寒函喊罕翰撼捍旱憾悍焊汗汉夯杭航壕嚎豪毫郝好耗号浩呵喝荷菏核禾和何合盒貉阂河涸赫褐鹤贺嘿黑痕很狠恨哼亨横衡恒轰哄烘虹鸿洪宏弘红喉侯猴吼厚候后呼乎忽瑚壶葫胡蝴狐糊湖弧虎唬护互沪户花哗华猾滑画划化话槐徊怀淮坏欢环桓还缓换患唤痪豢焕涣宦幻荒慌黄磺蝗簧皇凰惶煌晃幌恍谎灰挥辉徽恢蛔回毁悔慧卉惠晦贿秽会烩汇讳诲绘荤昏婚魂浑混豁活伙火获或惑霍货祸",
    ),
    (
        'j',
        "击圾基机畸稽积箕肌饥迹激讥鸡姬绩缉吉极棘辑籍集及急疾汲即嫉级挤几脊己蓟技冀季伎祭剂悸济寄寂计记既忌际妓继纪嘉枷夹佳家加荚颊贾甲钾假稼价架驾嫁歼监坚尖笺间煎兼肩艰奸缄茧检柬碱硷拣捡简俭剪减荐槛鉴践贱见键箭件健舰剑饯渐溅涧建僵姜将浆江疆蒋桨奖讲匠酱降蕉椒礁焦胶交郊浇骄娇嚼搅铰矫侥脚狡角饺缴绞剿教酵轿较叫窖揭接皆秸街阶截劫节桔杰捷睫竭洁结解姐戒藉芥界借介疥诫届巾筋斤金今津襟紧锦仅谨进靳晋禁近烬浸尽劲荆兢茎睛晶鲸京惊精粳经井警景颈静境敬镜径痉靖竟竞净炯窘揪究纠玖韭久灸九酒厩救旧臼舅咎就疚鞠拘狙疽居驹菊局咀矩举沮聚拒据巨具距踞锯俱句惧炬剧捐鹃娟倦眷卷绢撅攫抉掘倔爵觉决诀绝均菌钧军君峻俊竣浚郡骏",
    ),
    (
        'k',
        "喀咖卡咯开揩楷凯慨刊堪勘坎砍看康慷糠扛抗亢炕考拷烤靠坷苛柯棵磕颗科壳咳可渴克刻客课肯啃垦恳坑吭空恐孔控抠口扣寇枯哭窟苦酷库裤夸垮挎跨胯块筷侩快宽款匡筐狂框矿眶旷况亏盔岿窥葵奎魁傀馈愧溃坤昆捆困括扩廓阔",
    ),
    (
        'l',
        "垃拉喇蜡腊辣啦莱来赖蓝婪栏拦篮阑兰澜谰揽览懒缆烂滥琅榔狼廊郎朗浪捞劳牢老佬姥酪烙涝勒乐雷镭蕾磊累儡垒擂肋类泪棱楞冷厘梨犁黎篱狸离漓理李里鲤礼莉荔吏栗丽厉励砾历利傈例俐痢立粒沥隶力璃哩俩联莲连镰廉怜涟帘敛脸链恋炼练粮凉梁粱良两辆量晾亮谅撩聊僚疗燎寥辽潦了撂镣廖料列裂烈劣猎琳林磷霖临邻鳞淋凛赁吝拎玲菱零龄铃伶羚凌灵陵岭领另令溜琉榴硫馏留刘瘤流柳六龙聋咙笼窿隆垄拢陇楼娄搂篓漏陋芦卢颅庐炉掳卤虏鲁麓碌露路赂鹿潞禄录陆戮驴吕铝侣旅履屡缕虑氯律率滤绿峦挛孪滦卵乱掠略抡轮伦仑沦纶论萝螺罗逻锣箩骡裸落洛骆络",
    ),
    (
        'm',
        "妈麻玛码蚂马骂嘛吗埋买麦卖迈脉瞒馒蛮满蔓曼慢漫谩芒茫盲氓忙莽猫茅锚毛矛铆卯茂冒帽貌贸么玫枚梅酶霉煤没眉媒镁每美昧寐妹媚门闷们萌蒙檬盟锰猛梦孟眯醚靡糜迷谜弥米秘觅泌蜜密幂棉眠绵冕免勉娩缅面苗描瞄藐秒渺庙妙蔑灭民抿皿敏悯闽明螟鸣铭名命谬摸摹蘑模膜磨摩魔抹末莫墨默沫漠寞陌谋牟某拇牡亩姆母墓暮幕募慕木目睦牧穆",
    ),
    (
        'n',
        "拿哪呐钠那娜纳氖乃奶耐奈南男难囊挠脑恼闹淖呢馁内嫩能妮霓倪泥尼拟你匿腻逆溺蔫拈年碾撵捻念娘酿鸟尿捏聂孽啮镊镍涅您柠狞凝宁拧泞牛扭钮纽脓浓农弄奴努怒女暖虐疟挪懦糯诺",
    ),
    ('o', "哦欧鸥殴藕呕偶沤"),
    (
        'p',
        "啪趴爬帕怕琶拍排牌徘湃派攀潘盘磐盼畔判叛乓庞旁耪胖抛咆刨炮袍跑泡呸胚培裴赔陪配佩沛喷盆砰抨烹澎彭蓬棚硼篷膨朋鹏捧碰坯砒霹批披劈琵毗啤脾疲皮匹痞僻屁譬篇偏片骗飘漂瓢票撇瞥拼频贫品聘乒坪苹萍平凭瓶评屏坡泼颇婆破魄迫粕剖扑铺仆莆葡菩蒲埔朴圃普浦谱曝瀑",
    ),
    (
        'q',
        "期欺栖戚妻七凄漆柒沏其棋奇歧畦崎脐齐旗祈祁骑起岂乞企启契砌器气迄弃汽泣讫掐恰洽牵扦钎铅千迁签仟谦乾黔钱钳前潜遣浅谴堑嵌欠歉枪呛腔羌墙蔷强抢橇锹敲悄桥瞧乔侨巧鞘撬翘峭俏窍切茄且怯窃钦侵亲秦琴勤芹擒禽寝沁青轻氢倾卿清擎晴氰情顷请庆琼穷秋丘邱球求囚酋泅趋区蛆曲躯屈驱渠取娶龋趣去圈颧权醛泉全痊拳犬券劝缺炔瘸却鹊榷确雀裙群",
    ),
    (
        'r',
        "然燃冉染瓤壤攘嚷让饶扰绕惹热壬仁人忍韧任认刃妊纫扔仍日戎茸蓉荣融熔溶容绒冗揉柔肉茹蠕儒孺如辱乳汝入褥软阮蕊瑞锐闰润若弱",
    ),
    (
        's',
        "撒洒萨腮鳃塞赛三叁伞散桑嗓丧搔骚扫嫂瑟色涩森僧莎砂杀刹沙纱傻啥煞筛晒珊苫杉山删煽衫闪陕擅赡膳善汕扇缮墒伤商赏晌上尚裳梢捎稍烧芍勺韶少哨邵绍奢赊蛇舌舍赦摄射慑涉社设砷申呻伸身深娠绅神沈审婶甚肾慎渗声生甥牲升绳省盛剩胜圣师失狮施湿诗尸虱十石拾时什食蚀实识史矢使屎驶始式示士世柿事拭誓逝势是嗜噬适仕侍释饰氏市恃室视试收手首守寿授售受瘦兽蔬枢梳殊抒输叔舒淑疏书赎孰熟薯暑曙署蜀黍鼠属术述树束戍竖墅庶数漱恕刷耍摔衰甩帅栓拴霜双爽谁水睡税吮瞬顺舜说硕朔烁斯撕嘶思私司丝死肆寺嗣四伺似饲巳松耸怂颂送宋讼诵搜艘擞嗽苏酥俗素速粟僳塑溯宿诉肃酸蒜算虽隋随绥髓碎岁穗遂隧祟孙损笋蓑梭唆缩琐索锁所",
    ),
    (
        't',
        "塌他它她塔獭挞蹋踏胎苔抬台泰酞太态汰坍摊贪瘫滩坛檀痰潭谭谈坦毯袒碳探叹炭汤塘搪堂棠膛唐糖倘躺淌趟烫掏涛滔绦萄桃逃淘陶讨套特藤腾疼誊梯剔踢锑提题蹄啼体替嚏惕涕剃屉天添填田甜恬舔腆挑条迢眺跳贴铁帖厅听烃汀廷停亭庭挺艇通桐酮瞳同铜彤童桶捅筒统痛偷投头透凸秃突图徒途涂屠土吐兔湍团推颓腿蜕褪退吞屯臀拖托脱鸵陀驮驼椭妥拓唾",
    ),
    (
        'w',
        "挖哇蛙洼娃瓦袜歪外豌弯湾玩顽丸烷完碗挽晚皖惋宛婉万腕汪王亡枉网往旺望忘妄威巍微危韦违桅围唯惟为潍维苇萎委伟伪尾纬未蔚味畏胃喂魏位渭谓尉慰卫瘟温蚊文闻纹吻稳紊问嗡翁瓮挝蜗涡窝我斡卧握沃巫呜钨乌污诬屋无芜梧吾吴毋武五捂午舞伍侮坞戊雾晤物勿务悟误",
    ),
    (
        'x',
        "昔熙析西硒矽晰嘻吸锡牺稀息希悉膝夕惜熄烯溪汐犀檄袭席习媳喜铣洗系隙戏细瞎虾匣霞辖暇峡侠狭下厦夏吓掀锨先仙鲜纤咸贤衔舷闲涎弦嫌显险现献县腺馅羡宪陷限线相厢镶香箱襄湘乡翔祥详想响享项巷橡像向象萧硝霄削哮嚣销消宵淆晓小孝校肖啸笑效楔些歇蝎鞋协挟携邪斜胁谐写械卸蟹懈泄泻谢屑薪芯锌欣辛新忻心信衅星腥猩惺兴刑型形邢行醒幸杏性姓兄凶胸匈汹雄熊休修羞朽嗅锈秀袖绣墟戌需虚嘘须徐许蓄酗叙旭序畜恤絮婿绪续轩喧宣悬旋玄选癣眩绚靴薛学穴雪血勋熏循旬询寻驯巡殉汛训讯逊迅",
    ),
    (
        'y',
        "压押鸦鸭呀丫芽牙蚜崖衙涯雅哑亚讶焉咽阉烟淹盐严研蜒岩延言颜阎炎沿奄掩眼衍演艳堰燕厌砚雁唁彦焰宴谚验殃央鸯秧杨扬佯疡羊洋阳氧仰痒养样漾邀腰妖瑶摇尧遥窑谣姚咬舀药要耀椰噎耶爷野冶也页掖业叶曳腋夜液一壹医揖铱依伊衣颐夷遗移仪胰疑沂宜姨彝椅蚁倚已乙矣以艺抑易邑屹亿役臆逸肄疫亦裔意毅忆义益溢诣议谊译异翼翌绎茵荫因殷音阴姻吟银淫寅饮尹引隐印英樱婴鹰应缨莹萤营荧蝇迎赢盈影颖硬映哟拥佣臃痈庸雍踊蛹咏泳涌永恿勇用幽优悠忧尤由邮铀犹油游酉有友右佑釉诱又幼迂淤于盂榆虞愚舆余俞逾鱼愉渝渔隅予娱雨与屿禹宇语羽玉域芋郁吁遇喻峪御愈欲狱育誉浴寓裕预豫驭鸳渊冤元垣袁原援辕园员圆猿源缘远苑愿怨院曰约越跃钥岳粤月悦阅耘云郧匀陨允运蕴酝晕韵孕",
    ),
    (
        'z',
        "匝砸杂栽哉灾宰载再在咱攒暂赞赃脏葬遭糟凿藻枣早澡蚤躁噪造皂灶燥责择则泽贼怎增憎曾赠扎喳渣札轧铡闸眨栅榨咋乍炸诈摘斋宅窄债寨瞻毡詹粘沾盏斩辗崭展蘸栈占战站湛绽樟章彰漳张掌涨杖丈帐账仗胀瘴障招昭找沼赵照罩兆肇召遮折哲蛰辙者锗蔗这浙珍斟真甄砧臻贞针侦枕疹诊震振镇阵蒸挣睁征狰争怔整拯正政帧症郑证芝枝支吱蜘知肢脂汁之织职直植殖执值侄址指止趾只旨纸志挚掷至致置帜峙制智秩稚质炙痔滞治窒中盅忠钟衷终种肿重仲众舟周州洲诌粥轴肘帚咒皱宙昼骤珠株蛛朱猪诸诛逐竹烛煮拄瞩嘱主著柱助蛀贮铸筑住注祝驻抓爪拽专砖转撰赚篆桩庄装妆撞壮状椎锥追赘坠缀谆准捉拙卓桌琢茁酌啄着灼浊兹咨资姿滋淄孜紫仔籽滓子自渍字鬃棕踪宗综总纵邹走奏揍租足卒族祖诅阻组钻纂嘴醉最罪尊遵昨左佐柞做作坐座",
    ),
];

/// GB2312 未收录的生僻字或应用名常见多音字覆盖。
const EXTRA: &[(char, char)] = &[('乐', 'y')];

/// 首字母查找表：按字符排序的紧凑静态数组，首次使用时一次性构建，
/// 避免索引生成阶段对每个汉字线性扫描 GB2312 分组串。
fn initial_table() -> &'static [(char, char)] {
    static TABLE: OnceLock<Box<[(char, char)]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut v: Vec<(char, char)> = Vec::with_capacity(3800);
        for &(g, chars) in GROUPS {
            for ch in chars.chars() {
                v.push((ch, g));
            }
        }
        // EXTRA 排在同名分组条目之后，排序后去重保留后者（覆盖分组默认读音）。
        for &(ch, g) in EXTRA {
            v.push((ch, g));
        }
        v.sort_by_key(|&(c, _)| c);
        v.dedup_by(|a, b| {
            if a.0 == b.0 {
                b.1 = a.1;
                true
            } else {
                false
            }
        });
        v.into_boxed_slice()
    })
}

/// 单字转拼音首字母（小写字母）；非汉字或未知汉字返回 None。
fn initial_of(ch: char) -> Option<char> {
    let table = initial_table();
    table
        .binary_search_by_key(&ch, |&(c, _)| c)
        .ok()
        .map(|i| table[i].1)
}

/// 生成文本的检索首字母串：ASCII 字母数字保留小写，汉字取拼音首字母，其余字符跳过。
pub fn initials(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if let Some(lead) = initial_of(ch) {
            out.push(lead);
        }
    }
    out
}

/// 生成文本的检索全拼键（小写字母数字串）：
/// 首个元素为各字首选读音拼接的主组合，其余为多音字替换组合（最多 8 个）；
/// 每个字内部按「单个多音字替换 → 两处多音字组合」的顺序展开，保证常用读法优先。
/// 非汉字标点等无拼音字符跳过；不含任何可检索字符时返回空列表。
pub fn full_pinyin(text: &str) -> Vec<String> {
    let mut choices: Vec<Vec<String>> = Vec::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            choices.push(vec![ch.to_ascii_lowercase().to_string()]);
            continue;
        }
        let Some(multi) = ch.to_pinyin_multi() else {
            continue;
        };
        let mut readings: Vec<String> = Vec::new();
        for p in multi {
            let plain = p.plain().to_ascii_lowercase();
            if !plain.is_empty() && !readings.contains(&plain) {
                readings.push(plain);
            }
        }
        if !readings.is_empty() {
            choices.push(readings);
        }
    }
    if choices.is_empty() {
        return Vec::new();
    }
    let join = |idx: &[usize]| -> String {
        let mut s = String::new();
        for (group, &i) in choices.iter().zip(idx.iter()) {
            s.push_str(&group[i]);
        }
        s
    };
    let zero = vec![0usize; choices.len()];
    let mut out = vec![join(&zero)];
    for i in 0..choices.len() {
        for r in 1..choices[i].len() {
            let mut idx = zero.clone();
            idx[i] = r;
            push_variant(&mut out, join(&idx));
        }
    }
    if out.len() < MAX_FULL_PINYIN_VARIANTS {
        'pairs: for i in 0..choices.len() {
            for j in (i + 1)..choices.len() {
                for ri in 1..choices[i].len() {
                    for rj in 1..choices[j].len() {
                        if out.len() >= MAX_FULL_PINYIN_VARIANTS {
                            break 'pairs;
                        }
                        let mut idx = zero.clone();
                        idx[i] = ri;
                        idx[j] = rj;
                        push_variant(&mut out, join(&idx));
                    }
                }
            }
        }
    }
    out
}

fn push_variant(out: &mut Vec<String>, s: String) {
    if out.len() >= MAX_FULL_PINYIN_VARIANTS || s.is_empty() {
        return;
    }
    if !out.contains(&s) {
        out.push(s);
    }
}

/// 判断预生成的全拼键列表是否匹配查询串（任一变体以查询开头或包含查询）。
pub fn full_pinyin_matches(variants: &[String], q: &str) -> bool {
    !q.is_empty() && variants.iter().any(|p| p.starts_with(q) || p.contains(q))
}

/// 拼音匹配临时键缓存（最多 4096 条）。
fn pinyin_cache()
-> &'static std::sync::Mutex<std::collections::HashMap<String, (String, Vec<String>)>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, (String, Vec<String>)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 估算拼音匹配缓存当前占用字节（供工具箱内存显示）。
pub fn memory_estimate_bytes() -> usize {
    let cache = pinyin_cache();
    let Ok(g) = cache.try_lock() else {
        return 0;
    };
    let mut bytes = g.capacity()
        * (std::mem::size_of::<String>() + std::mem::size_of::<(String, Vec<String>)>());
    for (k, (ini, full)) in g.iter() {
        bytes += k.capacity() + ini.capacity();
        bytes += full.capacity() * std::mem::size_of::<String>()
            + full.iter().map(|s| s.capacity()).sum::<usize>();
    }
    bytes
}

/// 综合拼音匹配（首字母或全拼）：供未预生成索引键的临时列表过滤使用。
/// 同一个名称会在每次重绘 / 输入时反复过滤，此处缓存其检索键，避免逐字重算拼音与多音字组合。
pub fn matches_pinyin(text: &str, q: &str) -> bool {
    if q.is_empty() {
        return false;
    }
    let cache = pinyin_cache();
    if let Ok(g) = cache.lock() {
        if let Some((ini, full)) = g.get(text) {
            return ini.contains(q) || full_pinyin_matches(full, q);
        }
    }
    let key = (initials(text), full_pinyin(text));
    let hit = key.0.contains(q) || full_pinyin_matches(&key.1, q);
    if let Ok(mut g) = cache.lock() {
        if g.len() >= 4096 {
            g.clear();
        }
        g.insert(text.to_string(), key);
    }
    hit
}

#[cfg(test)]
mod tests {
    use super::{full_pinyin, initials, matches_pinyin};

    #[test]
    fn common_terms_initials() {
        assert_eq!(initials("记事本"), "jsb");
        assert_eq!(initials("计算器"), "jsq");
        assert_eq!(initials("微信"), "wx");
        assert_eq!(initials("控制面板"), "kzmb");
        assert_eq!(initials("任务管理器"), "rwglq");
        assert_eq!(initials("网易云音乐"), "wyyyy");
        assert_eq!(initials("Visual Studio Code"), "visualstudiocode");
        assert_eq!(initials("LiveCaptions 实时字幕"), "livecaptionssszm");
    }

    #[test]
    fn common_terms_full_pinyin() {
        let first = |t: &str| full_pinyin(t).into_iter().next().unwrap_or_default();
        assert_eq!(first("记事本"), "jishiben");
        assert_eq!(first("计算器"), "jisuanqi");
        assert_eq!(first("控制面板"), "kongzhimianban");
        assert_eq!(first("任务管理器"), "renwuguanliqi");
        assert_eq!(first("Visual Studio Code"), "visualstudiocode");
        assert_eq!(first("LiveCaptions 实时字幕"), "livecaptionsshishizimu");
        // 标点与空白跳过，不影响拼接。
        assert_eq!(first("微信 输入法"), "weixinshurufa");
        assert!(full_pinyin("!!!").is_empty());
    }

    #[test]
    fn polyphonic_readings_are_covered_and_bounded() {
        let music = full_pinyin("音乐");
        assert!(music.contains(&"yinyue".to_string()), "{music:?}");
        assert!(music.contains(&"yinle".to_string()), "{music:?}");
        let chongqing = full_pinyin("重庆");
        assert!(
            chongqing.contains(&"chongqing".to_string()),
            "{chongqing:?}"
        );
        let long = full_pinyin("银行行长音乐重庆重置重要会议");
        assert!(!long.is_empty());
        assert!(long.len() <= 8, "variants: {}", long.len());
    }

    #[test]
    fn matches_initials_or_full_pinyin() {
        assert!(matches_pinyin("记事本", "jsb"));
        assert!(matches_pinyin("记事本", "jishiben"));
        assert!(matches_pinyin("记事本", "jis"));
        assert!(matches_pinyin("网易云音乐", "yinyue"));
        assert!(!matches_pinyin("记事本", "jisuanqi"));
        assert!(!matches_pinyin("记事本", ""));
    }
}
