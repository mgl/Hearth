"""A bot for Discord, as anyone writes one: nothing here knows of Hearth."""

import io
import os

import discord
from discord import app_commands
from discord.ext import commands

intents = discord.Intents.all()
bot = commands.Bot(command_prefix="!", intents=intents)


class Why(discord.ui.Modal, title="Why?"):
    reason = discord.ui.TextInput(label="Your reason", placeholder="because")

    async def on_submit(self, interaction: discord.Interaction) -> None:
        await interaction.response.send_message(f"Noted: {self.reason.value}", ephemeral=True)


class Dice(discord.ui.View):
    def __init__(self) -> None:
        super().__init__(timeout=None)

    @discord.ui.button(label="Again", style=discord.ButtonStyle.primary, custom_id="again")
    async def again(self, interaction: discord.Interaction, button: discord.ui.Button) -> None:
        await interaction.response.edit_message(content=f"Again, {interaction.user.mention}")

    @discord.ui.button(label="Why", custom_id="why")
    async def why(self, interaction: discord.Interaction, button: discord.ui.Button) -> None:
        await interaction.response.send_modal(Why())

    @discord.ui.select(
        custom_id="color",
        placeholder="Which color?",
        options=[discord.SelectOption(label="Red"), discord.SelectOption(label="Blue")],
    )
    async def color(self, interaction: discord.Interaction, select: discord.ui.Select) -> None:
        await interaction.response.send_message(f"You like {select.values[0]}")

    @discord.ui.select(cls=discord.ui.UserSelect, custom_id="who")
    async def who(self, interaction: discord.Interaction, select: discord.ui.UserSelect) -> None:
        await interaction.response.send_message(f"Hello {select.values[0].mention}")


@bot.event
async def setup_hook() -> None:
    bot.add_view(Dice())
    bot.tree.add_command(team)
    await bot.tree.sync()


@bot.event
async def on_ready() -> None:
    print("ready in", ", ".join(g.name for g in bot.guilds))
    for guild in bot.guilds:
        await guild.text_channels[0].send("I am here")


@bot.tree.command(description="Roll dice")
@app_commands.describe(dice="Like 2d6")
async def roll(interaction: discord.Interaction, dice: str, times: int = 1) -> None:
    embed = discord.Embed(title="Dice", description=f"{dice} x{times}", color=0x57F287)
    embed.add_field(name="By", value=interaction.user.mention)
    await interaction.response.send_message(embed=embed, view=Dice())


@bot.tree.command(description="For you alone")
async def secret(interaction: discord.Interaction) -> None:
    await interaction.response.send_message("psst", ephemeral=True)


@bot.tree.command(description="Takes its time")
async def slow(interaction: discord.Interaction) -> None:
    await interaction.response.defer()
    await interaction.edit_original_response(content="done")
    await interaction.followup.send("and more")


@bot.tree.command(description="Asks why")
async def ask(interaction: discord.Interaction) -> None:
    await interaction.response.send_modal(Why())


@bot.tree.command(description="Put someone out")
@app_commands.default_permissions(kick_members=True)
async def kick(interaction: discord.Interaction, who: discord.Member) -> None:
    await who.kick()
    await interaction.response.send_message(f"{who.display_name} is out")


team = app_commands.Group(name="team", description="Teams")


@team.command(description="Join a team")
@app_commands.choices(size=[app_commands.Choice(name="Very big", value=100)])
async def join(
    interaction: discord.Interaction, role: discord.Role, size: app_commands.Choice[int]
) -> None:
    assert isinstance(interaction.user, discord.Member)
    await interaction.user.add_roles(role)
    await interaction.response.send_message(f"{role.name} {size.value}")


@bot.command()
async def ping(ctx: commands.Context, who: discord.Member) -> None:
    await ctx.reply(f"pong {who.mention}")


@bot.command()
async def file(ctx: commands.Context) -> None:
    await ctx.send("here", file=discord.File(io.BytesIO(b"from the bot"), "given.txt"))


@bot.event
async def on_message(message: discord.Message) -> None:
    if message.author == bot.user:
        return
    for a in message.attachments:
        said = (await a.read()).decode()
        await message.channel.send(f"{a.filename}: {said}")
    await bot.process_commands(message)


@bot.event
async def on_member_join(member: discord.Member) -> None:
    await member.guild.text_channels[0].send(f"Welcome {member.mention}")


@bot.event
async def on_reaction_add(reaction: discord.Reaction, user: discord.Member) -> None:
    await reaction.message.add_reaction("👍")
    await reaction.message.channel.send(f"{user.display_name} {reaction.emoji}")


bot.run(os.environ["DISCORD_TOKEN"])
