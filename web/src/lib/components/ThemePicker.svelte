<!-- The themes as cards, each with a small picture of the UI in its look. -->
<script lang="ts">
	import { theme, THEMES } from '#lib/theme.svelte.ts';
</script>

<div class="themes" role="radiogroup" aria-labelledby="theme-title">
	{#each THEMES as t (t.id)}
		<label class={['choice', { on: theme.id === t.id }]}>
			<input type="radio" name="theme" value={t.id} bind:group={theme.id} />
			<span class="choice-title">{t.name}</span>
			<span class="choice-desc">{t.description}</span>
			<span class="preview" data-theme={t.id} aria-hidden="true">
				<span class="side"><i class="on"></i><i></i><i></i></span>
				<span class="main">
					<span class="covers"><i></i><i></i><i></i></span>
					<span class="card"><b></b><i></i><em></em></span>
				</span>
			</span>
		</label>
	{/each}
</div>

<style>
	.themes {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
		gap: 12px;
	}
	.preview {
		display: grid;
		grid-template-columns: 26% minmax(0, 1fr);
		height: 112px;
		margin-top: 10px;
		/* Out to the card's padding on the radio button's side. */
		margin-right: -24px;
		overflow: hidden;
		border: 1px solid var(--border-strong);
		border-radius: min(10px, var(--max-radius));
		background: var(--bg);
	}
	.side {
		display: grid;
		align-content: start;
		gap: 6px;
		padding: 10px 8px;
		border-right: 1px solid var(--border);
	}
	.side i {
		height: 9px;
		border-radius: min(5px, var(--max-radius));
		background: var(--surface-hover);
	}
	.side .on {
		background: color-mix(in oklab, var(--accent) 35%, transparent);
	}
	.main {
		display: grid;
		grid-template-rows: minmax(0, 1fr) auto;
		gap: 8px;
		padding: 10px;
	}
	.covers {
		display: grid;
		grid-template-columns: repeat(3, 1fr);
		gap: 6px;
	}
	.covers i {
		border-radius: min(6px, var(--max-radius));
		background: var(--surface-hover);
	}
	.card {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		align-items: center;
		gap: 4px 8px;
		padding: 7px 8px;
		border: 1px solid var(--border);
		border-radius: min(8px, var(--max-radius));
		background: var(--bg-raised);
		box-shadow: var(--shadow);
	}
	.card b,
	.card i {
		height: 4px;
		border-radius: min(2px, var(--max-radius));
	}
	.card b {
		width: 70%;
		background: var(--text);
	}
	.card i {
		width: 45%;
		background: var(--text-3);
	}
	.card em {
		grid-area: 1 / 2 / 3 / 3;
		width: 30px;
		height: 13px;
		border-radius: var(--max-radius);
		background: var(--accent);
	}
</style>
