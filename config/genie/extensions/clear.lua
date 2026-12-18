return {
  title = "Clear",
  commands = {
    {
      name = "clear",
      title = "Clear conversation",
      run = function(state)
        genie.set_input("")
        genie.new_chat()
      end,
    },
  },
}
