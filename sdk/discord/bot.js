// A bot for Discord, as anyone writes one: nothing here knows of Hearth.
const {
  ActionRowBuilder,
  ApplicationCommandOptionType: Option,
  AttachmentBuilder,
  ButtonBuilder,
  ButtonStyle,
  Client,
  EmbedBuilder,
  Events,
  GatewayIntentBits,
  MessageFlags,
  ModalBuilder,
  PermissionFlagsBits,
  REST,
  Routes,
  SlashCommandBuilder,
  StringSelectMenuBuilder,
  TextInputBuilder,
  TextInputStyle,
  UserSelectMenuBuilder,
} = require("discord.js");

const client = new Client({
  intents: [
    GatewayIntentBits.Guilds,
    GatewayIntentBits.GuildMembers,
    GatewayIntentBits.GuildMessages,
    GatewayIntentBits.GuildMessageReactions,
    GatewayIntentBits.MessageContent,
    GatewayIntentBits.DirectMessages,
  ],
});

const commands = [
  new SlashCommandBuilder()
    .setName("roll")
    .setDescription("Roll dice")
    .addStringOption((o) => o.setName("dice").setDescription("Like 2d6").setRequired(true))
    .addIntegerOption((o) => o.setName("times").setDescription("How many times")),
  new SlashCommandBuilder().setName("secret").setDescription("For you alone"),
  new SlashCommandBuilder().setName("slow").setDescription("Takes its time"),
  new SlashCommandBuilder().setName("ask").setDescription("Asks why"),
  new SlashCommandBuilder()
    .setName("kick")
    .setDescription("Put someone out")
    .setDefaultMemberPermissions(PermissionFlagsBits.KickMembers)
    .addUserOption((o) => o.setName("who").setDescription("Who").setRequired(true)),
  {
    name: "team",
    description: "Teams",
    options: [
      {
        type: Option.Subcommand,
        name: "join",
        description: "Join a team",
        options: [
          { type: Option.Role, name: "role", description: "Which", required: true },
          {
            type: Option.Integer,
            name: "size",
            description: "How big",
            required: true,
            choices: [{ name: "Very big", value: 100 }],
          },
        ],
      },
    ],
  },
];

const why = () =>
  new ModalBuilder()
    .setCustomId("because")
    .setTitle("Why?")
    .addComponents(
      new ActionRowBuilder().addComponents(
        new TextInputBuilder()
          .setCustomId("reason")
          .setLabel("Your reason")
          .setPlaceholder("because")
          .setStyle(TextInputStyle.Short),
      ),
    );

const parts = () => [
  new ActionRowBuilder().addComponents(
    new ButtonBuilder().setCustomId("again").setLabel("Again").setStyle(ButtonStyle.Primary),
    new ButtonBuilder().setCustomId("why").setLabel("Why").setStyle(ButtonStyle.Secondary),
  ),
  new ActionRowBuilder().addComponents(
    new StringSelectMenuBuilder()
      .setCustomId("color")
      .setPlaceholder("Which color?")
      .addOptions({ label: "Red", value: "Red" }, { label: "Blue", value: "Blue" }),
  ),
  new ActionRowBuilder().addComponents(new UserSelectMenuBuilder().setCustomId("who")),
];

const does = {
  async roll(i) {
    const embed = new EmbedBuilder()
      .setTitle("Dice")
      .setDescription(`${i.options.getString("dice")} x${i.options.getInteger("times") ?? 1}`)
      .setColor(0x57f287)
      .addFields({ name: "By", value: `${i.user}`, inline: true });
    await i.reply({ embeds: [embed], components: parts() });
  },
  secret: (i) => i.reply({ content: "psst", flags: MessageFlags.Ephemeral }),
  async slow(i) {
    await i.deferReply();
    await i.editReply("done");
    await i.followUp("and more");
  },
  ask: (i) => i.showModal(why()),
  async kick(i) {
    const who = i.options.getMember("who");
    await who.kick();
    await i.reply(`${who.displayName} is out`);
  },
  async team(i) {
    const role = i.options.getRole("role");
    await i.member.roles.add(role);
    await i.reply(`${role.name} ${i.options.getInteger("size")}`);
  },
  again: (i) => i.update(`Again, ${i.user}`),
  why: (i) => i.showModal(why()),
  color: (i) => i.reply(`You like ${i.values[0]}`),
  who: (i) => i.reply(`Hello ${i.users.first()}`),
  because: (i) =>
    i.reply({
      content: `Noted: ${i.fields.getTextInputValue("reason")}`,
      flags: MessageFlags.Ephemeral,
    }),
};

client.on(Events.InteractionCreate, (i) => does[i.isCommand() ? i.commandName : i.customId](i));

client.once(Events.ClientReady, async (me) => {
  console.log("ready in", me.guilds.cache.map((g) => g.name).join(", "));
  // as the guide has it, in a program of its own
  const rest = new REST().setToken(process.env.DISCORD_TOKEN);
  await rest.put(Routes.applicationCommands(me.application.id), { body: commands });
  for (const guild of me.guilds.cache.values()) {
    await guild.channels.cache.first().send("I am here");
  }
});

client.on(Events.MessageCreate, async (message) => {
  if (message.author.bot) return;
  for (const a of message.attachments.values()) {
    const said = await (await fetch(a.url)).text();
    await message.channel.send(`${a.name}: ${said}`);
  }
  if (message.content.startsWith("!ping")) {
    await message.reply(`pong ${message.mentions.members.first()}`);
  }
  if (message.content === "!file") {
    const file = new AttachmentBuilder(Buffer.from("from the bot"), { name: "given.txt" });
    await message.channel.send({ content: "here", files: [file] });
  }
});

client.on(Events.GuildMemberAdd, (member) =>
  member.guild.channels.cache.first().send(`Welcome ${member}`),
);

client.on(Events.MessageReactionAdd, async (reaction, user) => {
  await reaction.message.react("👍");
  const member = reaction.message.guild.members.cache.get(user.id);
  await reaction.message.channel.send(`${member.displayName} ${reaction.emoji.name}`);
});

client.login(process.env.DISCORD_TOKEN);
