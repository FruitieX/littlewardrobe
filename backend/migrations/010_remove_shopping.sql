-- The shopping list inherited from the app this one started from is gone.
-- Household state keeps only the wardrobe collections, history keeps only
-- wardrobe changes, and the shopping-only tables are dropped. Every statement
-- is a no-op on data that is already clean.
DROP TABLE IF EXISTS item_icon_jobs;
DROP TABLE IF EXISTS item_icon_attempts;
DROP TABLE IF EXISTS ai_proposals;
UPDATE households SET state=json_remove(state,
    '$.items','$.stores','$.storeId','$.plan','$.purchases','$.customProducts',
    '$.customRecipes','$.favoriteRecipeIds','$.planCoverage','$.purchasedCoverage',
    '$.recipeBook','$.groups','$.pantry','$.servings','$.mealFeedback',
    '$.suggestionFeedback','$.preferences','$.productImages','$.productGroups',
    '$.productDetails','$.archivedProductIds');
UPDATE providers SET config=json_remove(config,'$.autoItemIcons','$.prompts');
DELETE FROM events WHERE kind IN ('checkItem','addItem','addIngredients','removeItem','editItem','mealFeedback','finishTrip','observePantry','applyProposal','generateItemIcon');
DELETE FROM events WHERE json_array_length(changes)>0 AND NOT EXISTS(
    SELECT 1 FROM json_each(events.changes)
    WHERE json_extract(value,'$.collection') IN ('garments','children','locations','saleListings'));
UPDATE events SET changes=(
    SELECT json_group_array(json(value) ORDER BY key) FROM json_each(events.changes)
    WHERE json_extract(value,'$.collection') IN ('garments','children','locations','saleListings'))
WHERE EXISTS(
    SELECT 1 FROM json_each(events.changes)
    WHERE json_extract(value,'$.collection') NOT IN ('garments','children','locations','saleListings'));
UPDATE events SET detail=json_remove(detail,'$.storeId') WHERE json_type(detail,'$.storeId') IS NOT NULL;
INSERT OR IGNORE INTO schema_migrations(version,applied_at) VALUES(10,datetime('now'));
