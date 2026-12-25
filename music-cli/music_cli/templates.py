import click
from music import (
    Config,
    PathTemplate,
    evaluate_release_template,
    evaluate_track_template,
    get_sample_music,
)


def preview_path_templates(c: Config) -> None:
    _preview_release_template(c, "Source Directory - Release", c.path_templates.source.release)
    _preview_track_template(c, "Source Directory - Track", c.path_templates.source.track)
    for view in c.vfs.views:
        click.echo()
        if view.entity not in ["track", "playlist"]:
            _preview_release_template(c, f"{view.name} - Release", view.path_templates.release)
        _preview_track_template(c, f"{view.name} - Track", view.path_templates.track)


def _preview_release_template(c: Config, label: str, template: PathTemplate) -> None:
    (kimlip, _), (youngforever, _), (debussy, _) = get_sample_music(c)
    click.secho(f"{label}:", dim=True, underline=True)
    click.secho("  Sample 1: ", dim=True, nl=False)
    click.secho(evaluate_release_template(template, kimlip, position="1"))
    click.secho("  Sample 2: ", dim=True, nl=False)
    click.secho(evaluate_release_template(template, youngforever, position="2"))
    click.secho("  Sample 3: ", dim=True, nl=False)
    click.secho(evaluate_release_template(template, debussy, position="3"))


def _preview_track_template(c: Config, label: str, template: PathTemplate) -> None:
    (_, kimlip), (_, bts), (_, debussy) = get_sample_music(c)

    click.secho(f"{label}:", dim=True, underline=True)
    click.secho("  Sample 1: ", dim=True, nl=False)
    click.secho(evaluate_track_template(template, kimlip, position="1"))
    click.secho("  Sample 2: ", dim=True, nl=False)
    click.secho(evaluate_track_template(template, bts, position="2"))
    click.secho("  Sample 3: ", dim=True, nl=False)
    click.secho(evaluate_track_template(template, debussy, position="3"))
